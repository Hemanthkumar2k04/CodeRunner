//! Settings, read from environment variables once at startup.

use std::{env, str::FromStr, time::Duration};

use anyhow::{Context, Result, ensure};

#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    pub python_image: String,
    /// Memory limit per container, in bytes.
    pub memory: i64,
    /// CPU limit per container, in billionths of a CPU, as Docker counts it.
    pub nano_cpus: i64,
    pub limits: Limits,
}

/// What a single run may use before the server ends it.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub time: Duration,
    /// Bytes of output, standard output and error together.
    pub output: usize,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let cpus: f64 = setting("DOCKER_CPUS", "0.5")?;
        ensure!(cpus > 0.0, "DOCKER_CPUS must be more than 0");
        let seconds: u64 = setting("RUN_TIME_LIMIT_SECONDS", "300")?;
        ensure!(seconds > 0, "RUN_TIME_LIMIT_SECONDS must be more than 0");

        Ok(Self {
            port: setting("PORT", "3000")?,
            python_image: setting("PYTHON_RUNTIME_IMAGE", "python-runtime")?,
            memory: parse_memory(&setting::<String>("DOCKER_MEMORY_PYTHON", "2048m")?)
                .context("DOCKER_MEMORY_PYTHON must look like 512m or 2g")?,
            nano_cpus: (cpus * 1e9) as i64,
            limits: Limits {
                time: Duration::from_secs(seconds),
                output: setting("RUN_OUTPUT_LIMIT_BYTES", "1000000")?,
            },
        })
    }
}

fn setting<T>(name: &str, default: &str) -> Result<T>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    let value = env::var(name).unwrap_or_else(|_| default.to_owned());
    value
        .trim()
        .parse()
        .with_context(|| format!("{name} has an invalid value: \"{value}\""))
}

/// Parse a Docker-style memory size such as `512m` or `2g`.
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
