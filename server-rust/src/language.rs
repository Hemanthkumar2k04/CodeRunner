//! The languages, and the command that runs a set of files in each of them.
//!
//! To add a language, add it here and build its image in `runtimes/`.

use crate::files::{self, SourceFile};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Python,
    JavaScript,
    Java,
    Cpp,
    Sql,
}

// Scripts for `sh -c`. File names only reach them as arguments, never as part of the
// script. What the compilers produce goes to /tmp, away from the user's own files.

/// `$0` is the compiler. Without a terminal, C keeps what `printf` writes until there is a lot
/// of it or the program ends. The extra file changes that, as nobody would see a prompt before
/// the input, or what was written before a crash.
const C_OR_CPP: &str = r#"
cat > /tmp/start.c <<'END'
#include <stdio.h>
__attribute__((constructor)) static void start(void) { setvbuf(stdout, NULL, _IONBF, 0); }
END
"$0" -o /tmp/program "$@" /tmp/start.c && exec /tmp/program"#;

/// `$0` is the file to run. Without the preloaded script, Node.js never exits if a program
/// closes its input while handling a line, as programs that use `readline` do. The script
/// leaves `process.stdin` alone until it is used, as opening it affects other ways to read.
const JAVASCRIPT: &str = r#"
cat > /tmp/stdin.js <<'END'
const { get } = Object.getOwnPropertyDescriptor(process, 'stdin');
let stdin;
Object.defineProperty(process, 'stdin', {
    configurable: true,
    enumerable: true,
    get() {
        stdin ??= get.call(process)
            .on('pause', () => stdin.unref?.())
            .on('resume', () => stdin.ref?.());
        return stdin;
    },
});
END
exec node -r /tmp/stdin.js "$0""#;

/// `$0` is the class to run. The options make small programs start sooner.
const JAVA: &str = r#"
javac -J-XX:TieredStopAtLevel=1 -J-XX:+UseSerialGC -sourcepath . -d /tmp/classes "$@" &&
exec java -XX:TieredStopAtLevel=1 -XX:+UseSerialGC -Xms8m -Xmx256m -cp /tmp/classes:. "$0""#;

/// `$0` is the file to run. Waits for the database, which needs a moment in a new
/// container and after a reset. It must connect over TCP: while a new database is set
/// up, a temporary server that is about to restart already answers on the socket.
/// The image turns `synchronous_commit` off, but then a reset right after the run would
/// lose the last changes.
const SQL: &str = r#"
export PGHOST=127.0.0.1 PGUSER=root PGDATABASE=devdb PGPASSWORD=root
export PGOPTIONS='-c synchronous_commit=on'
tries=0
until psql -c 'SELECT 1' >/dev/null 2>&1; do
    tries=$((tries + 1))
    if [ $tries -gt 600 ]; then echo 'The database did not start.' >&2; exit 1; fi
    sleep 0.05
done
exec psql -f "$0""#;

impl Language {
    pub const ALL: [Self; 5] = [
        Self::Python,
        Self::JavaScript,
        Self::Java,
        Self::Cpp,
        Self::Sql,
    ];

    /// The name that the client uses.
    pub fn name(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::JavaScript => "javascript",
            Self::Java => "java",
            Self::Cpp => "cpp", // C as well
            Self::Sql => "sql",
        }
    }

    fn command(self, entry: &SourceFile, files: &[SourceFile]) -> Vec<String> {
        let command = |parts: &[&str]| parts.iter().map(|part| (*part).to_owned()).collect();
        let shell = |script, zero, sources: Vec<&str>| {
            command(&[&["/bin/sh", "-c", script, zero], sources.as_slice()].concat())
        };
        // A path cannot be mistaken for an option, as `files` rejects a leading `-`.
        match self {
            Self::Python => command(&["python", "-u", &entry.path]),
            Self::JavaScript => shell(JAVASCRIPT, &entry.path, vec![]),
            Self::Sql => shell(SQL, &entry.path, vec![]),
            // The folder of the file and those below it, so that `lab1/Main.java` and
            // `lab2/Main.java` do not clash. `-sourcepath` finds packages elsewhere.
            Self::Java => {
                let sources = files.iter().filter(|file| {
                    file.extension() == "java" && file.path.starts_with(entry.folder())
                });
                let sources = sources.map(|file| file.path.as_str()).collect();
                shell(JAVA, &java_class(entry), sources)
            }
            // The folder of the file only, as folders below it often hold other programs.
            Self::Cpp => {
                let (compiler, extensions): (_, &[_]) = match entry.extension() {
                    "c" => ("gcc", &["c"]),
                    _ => ("g++", &["cpp", "cc", "cxx"]),
                };
                let sources = files.iter().filter(|file| {
                    extensions.contains(&file.extension()) && file.folder() == entry.folder()
                });
                let sources = sources.map(|file| file.path.as_str()).collect();
                shell(C_OR_CPP, compiler, sources)
            }
        }
    }
}

/// The full name of the class in a Java file, such as `shapes.Circle`.
fn java_class(file: &SourceFile) -> String {
    let class = file.name().trim_end_matches(".java");
    let package = file.content.lines().find_map(|line| {
        let name = line.trim().strip_prefix("package ")?.split(';').next()?;
        Some(name.trim())
    });
    package.map_or_else(|| class.to_owned(), |package| format!("{package}.{class}"))
}

/// Files that are safe to put in a container, and the command that runs them.
#[derive(Debug)]
pub struct Job {
    pub language: Language,
    pub files: Vec<SourceFile>,
    pub command: Vec<String>,
}

impl Job {
    /// Check a request. The error is shown to the user as it is.
    pub fn new(language: &str, files: Vec<SourceFile>) -> Result<Self, String> {
        files::validate(&files).map_err(|error| format!("Validation Error: {error}"))?;
        let known = Language::ALL.into_iter().find(|l| l.name() == language);
        let language = known.ok_or_else(|| format!("Error: Unsupported language '{language}'"))?;
        let entry = files.iter().find(|file| file.to_be_exec);
        let entry = entry.ok_or("Error: No entry file marked for execution.")?;
        let command = language.command(entry, &files);
        Ok(Self {
            language,
            files,
            command,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The arguments of a job's command. The first of the files is the one to run.
    fn arguments(language: &str, files: &[(&str, &str)]) -> Vec<String> {
        let files = files
            .iter()
            .enumerate()
            .map(|(i, (path, content))| SourceFile {
                path: (*path).into(),
                content: (*content).into(),
                to_be_exec: i == 0,
            });
        let command = Job::new(language, files.collect()).unwrap().command;
        let skip = if command[0] == "/bin/sh" { 3 } else { 0 };
        command[skip..].to_vec()
    }

    #[test]
    fn runs_the_marked_file() {
        let run = |language, path| arguments(language, &[(path, ""), ("other.x", "")]);
        assert_eq!(run("python", "a/b.py"), ["python", "-u", "a/b.py"]);
        assert_eq!(run("javascript", "a.js"), ["a.js"]);
        assert_eq!(run("sql", "a.sql"), ["a.sql"]);
    }

    #[test]
    fn compiles_c_and_cpp_separately_and_per_folder() {
        let others = [
            "b.cpp",
            "c.c",
            "lab/main.cpp",
            "lab/x.cc",
            "data.txt",
            "h.h",
        ]
        .map(|p| (p, ""));
        let run = |path| arguments("cpp", &[&[(path, "")], others.as_slice()].concat());
        assert_eq!(run("a.cpp"), ["g++", "a.cpp", "b.cpp"]);
        assert_eq!(run("a.c"), ["gcc", "a.c", "c.c"]);
        assert_eq!(
            run("lab/a.cpp"),
            ["g++", "lab/a.cpp", "lab/main.cpp", "lab/x.cc"]
        );
    }

    #[test]
    fn compiles_java_files_in_and_below_the_folder() {
        let others = ["lab1/Main.java", "lab2/util/U.java", "lab22/Main.java"].map(|p| (p, ""));
        let run = |path| arguments("java", &[&[(path, "")], others.as_slice()].concat());
        assert_eq!(
            run("lab2/Main.java"),
            ["Main", "lab2/Main.java", "lab2/util/U.java"]
        );
        assert_eq!(run("App.java").len(), 1 + 4);
    }

    #[test]
    fn finds_the_package_of_a_java_class() {
        let run = |content| arguments("java", &[("a/Main.java", content)]).swap_remove(0);
        assert_eq!(
            run("// package no;\n  package a.b ; \nclass Main {}"),
            "a.b.Main"
        );
        assert_eq!(run("class Main { String s = \"package x;\"; }"), "Main");
    }

    #[test]
    fn explains_why_a_request_cannot_run() {
        let error = |language, path: &str, to_be_exec| {
            let (path, content) = (path.into(), String::new());
            let file = SourceFile {
                path,
                content,
                to_be_exec,
            };
            Job::new(language, vec![file]).unwrap_err()
        };
        assert!(error("python", "main.py", false).contains("No entry file"));
        assert!(error("python", "../main.py", true).contains("Validation Error"));
        assert!(error("cobol", "main.cob", true).contains("'cobol'"));
    }
}
