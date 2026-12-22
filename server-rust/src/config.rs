//! Settings, read from environment variables once at startup.

use std::{collections::HashMap, env, fmt::Display, str::FromStr, time::Duration};

use anyhow::{Result, anyhow, ensure};

use crate::{language::Language, subnets::Pool};

pub struct Config {
    pub port: u16,
    runtimes: HashMap<Language, Runtime>,
    /// CPU limit per container, in billionths of a CPU, as Docker counts it.
    pub nano_cpus: i64,
    pub limits: Limits,
    pub subnet_pools: [Pool; 2],
    /// How long an unused container is kept.
    pub container_ttl: Duration,

    /// How many programs run at once, how many more may wait, and how long.
    pub max_running: usize,
    pub max_waiting: usize,
    pub max_wait: Duration,
    /// Runs per 10 seconds from one browser, and per minute from one address over HTTP.
    pub browser_rate: u32,
    pub api_rate: u32,
}

/// The containers of one language.
pub struct Runtime {
    pub image: String,
    /// Memory limit, in bytes.
    pub memory: i64,
}

/// What a single run may use before the server ends it.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub time: Duration,
    /// How long nothing may be typed or printed. Ends programs that wait for input from
    /// someone who has left, and endless loops.
    pub idle: Duration,
    /// Bytes of output, standard output and error together.
    pub output: usize,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let cpus: f64 = setting("DOCKER_CPUS", "0.5")?;
        ensure!(cpus > 0.0, "DOCKER_CPUS must be more than 0");
        let time_limit = |name, default| {
            let seconds = setting(name, default)?;
            ensure!(seconds > 0, "{name} must be more than 0");
            Ok(Duration::from_secs(seconds))
        };

        let milliseconds = |name, default| setting(name, default).map(Duration::from_millis);
        let max_running = setting("MAX_CONCURRENT_SESSIONS", "50")?;
        ensure!(
            max_running > 0,
            "MAX_CONCURRENT_SESSIONS must be more than 0"
        );

        Ok(Self {
            port: setting("PORT", "3000")?,
            runtimes: runtimes()?,
            nano_cpus: (cpus * 1e9) as i64,
            limits: Limits {
                time: time_limit("RUN_TIME_LIMIT_SECONDS", "1800")?,
                idle: time_limit("RUN_IDLE_LIMIT_SECONDS", "300")?,
                output: setting("RUN_OUTPUT_LIMIT_BYTES", "1000000")?,
            },
            subnet_pools: [
                setting("DOCKER_SUBNET_POOL1", "10.201")?,
                setting("DOCKER_SUBNET_POOL2", "10.202")?,
            ],
            container_ttl: milliseconds("SESSION_TTL", "900000")?,
            max_running,
            max_waiting: setting("MAX_QUEUE_SIZE", "200")?,
            max_wait: milliseconds("QUEUE_TIMEOUT", "60000")?,
            browser_rate: setting("RATE_LIMIT_SOCKET_RUN", "10")?,
            api_rate: setting("RATE_LIMIT_API_RUN", "30")?,
        })
    }

    pub fn runtime(&self, language: Language) -> &Runtime {
        &self.runtimes[&language]
    }
}

fn runtimes() -> Result<HashMap<Language, Runtime>> {
    let runtime = |language| {
        let (image, default_image, memory, default_memory) = match language {
            Language::Python => (
                "PYTHON_RUNTIME_IMAGE",
                "python-runtime",
                "DOCKER_MEMORY_PYTHON",
                "2048m",
            ),
            Language::JavaScript => (
                "JAVASCRIPT_RUNTIME_IMAGE",
                "javascript-runtime",
                "DOCKER_MEMORY",
                "512m",
            ),
            Language::Java => (
                "JAVA_RUNTIME_IMAGE",
                "java-runtime",
                "DOCKER_MEMORY",
                "512m",
            ),
            Language::Cpp => ("CPP_RUNTIME_IMAGE", "cpp-runtime", "DOCKER_MEMORY", "512m"),
            Language::Sql => (
                "POSTGRES_RUNTIME_IMAGE",
                "postgres-runtime",
                "DOCKER_MEMORY_SQL",
                "1024m",
            ),
        };
        let runtime = Runtime {
            image: setting(image, default_image)?,
            memory: setting::<Memory>(memory, default_memory)?.0,
        };
        Ok((language, runtime))
    };
    Language::ALL.into_iter().map(runtime).collect()
}

fn setting<T: FromStr<Err: Display>>(name: &str, default: &str) -> Result<T> {
    let value = env::var(name).unwrap_or_else(|_| default.to_owned());
    let parsed = value.trim().parse();
    parsed.map_err(|error| anyhow!("{name} has an invalid value, \"{value}\": {error}"))
}

/// An amount of memory in bytes, written as for Docker: `512m` or `2g`.
struct Memory(i64);

impl FromStr for Memory {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        parse_memory(value)
            .map(Self)
            .ok_or("expected e.g. 512m or 2g")
    }
}

fn parse_memory(value: &str) -> Option<i64> {
    let value = value.trim().to_ascii_lowercase();
    let digits = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &value[digits.len()..] {
        "" | "b" => 1,
        "k" | "kb" => 1 << 10,
        "m" | "mb" => 1 << 20,
        "g" | "gb" => 1 << 30,
        _ => return None,
    };
    let amount: i64 = digits.parse().ok()?;
    amount.checked_mul(unit).filter(|bytes| *bytes > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_docker_memory_sizes() {
        assert_eq!(parse_memory("512m"), Some(512 << 20));
        assert_eq!(parse_memory(" 2G "), Some(2 << 30));
        assert_eq!(parse_memory("1024"), Some(1024));
    }

    #[test]
    fn rejects_bad_memory_sizes() {
        for value in ["", "m", "-1m", "0", "12x", "9999999999g"] {
            assert_eq!(parse_memory(value), None, "{value:?}");
        }
    }
}
