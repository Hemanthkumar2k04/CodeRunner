//! Everything the server asks of Docker.

use std::{collections::HashMap, pin::Pin, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use bollard::{
    Docker as Api, body_full,
    container::LogOutput,
    errors::Error as ApiError,
    exec::{CreateExecOptions, StartExecOptions, StartExecResults},
    models::{ContainerCreateBody, HostConfig, NetworkCreateRequest},
    query_parameters::{
        ListContainersOptionsBuilder, ListNetworksOptionsBuilder, RemoveContainerOptionsBuilder,
        UploadToContainerOptionsBuilder,
    },
};
use futures_util::{Stream, StreamExt, future::join_all};
use tokio::{io::AsyncWrite, time::timeout};

use crate::{config::Config, files::SourceFile};

/// Marks what belongs to this server. The Node server uses other names, so the
/// two can run on one machine without deleting each other's containers.
const LABEL: &str = "coderunner.server=rust";
const NETWORK_PREFIX: &str = "coderunner-rust-";

const WORK_DIR: &str = "/app";

/// Keeps a container alive between runs. A loop, because `reset` kills the `sleep`,
/// and a shell, because it also collects processes that a program left behind.
const IDLE: &str = "while :; do sleep 86400; done";

/// Kills every process except the first one, then deletes the files of the last run.
const RESET: &str = "kill -9 -1; find /app /tmp -mindepth 1 -delete";
const RESET_TIMEOUT: Duration = Duration::from_secs(5);

/// Threads and processes per container, so a fork bomb cannot take the host down.
const MAX_PROCESSES: i64 = 256;

#[derive(Clone)]
pub struct Docker(Api);

/// A program running in a container.
pub struct Program {
    pub exec_id: String,
    pub output: Pin<Box<dyn Stream<Item = Result<LogOutput, ApiError>> + Send>>,
    pub input: Pin<Box<dyn AsyncWrite + Send>>,
}

fn labels() -> HashMap<String, String> {
    let (key, value) = LABEL.split_once('=').expect("LABEL is key=value");
    HashMap::from([(key.to_owned(), value.to_owned())])
}

fn strings(values: &[&str]) -> Option<Vec<String>> {
    Some(values.iter().map(|value| (*value).to_owned()).collect())
}

impl Docker {
    pub async fn connect() -> Result<Self> {
        let api = Api::connect_with_current_context().or_else(|_| Api::connect_with_defaults())?;
        api.ping()
            .await
            .context("cannot reach Docker; is it running, and may this user access it?")?;
        Ok(Self(api))
    }

    /// Create the network that a session's containers share with each other only.
    pub async fn create_network(&self, session: &str) -> Result<String> {
        let name = format!("{NETWORK_PREFIX}{session}");
        let request = NetworkCreateRequest {
            name: name.clone(),
            driver: Some("bridge".to_owned()),
            labels: Some(labels()),
            ..Default::default()
        };
        self.0
            .create_network(request)
            .await
            .context("creating the network")?;
        Ok(name)
    }

    /// Create and start a container. The network is set at creation: connecting it
    /// afterwards would leave the container on Docker's shared default bridge as well.
    pub async fn create_container(&self, network: &str, config: &Config) -> Result<String> {
        let body = ContainerCreateBody {
            image: Some(config.python_image.clone()),
            entrypoint: strings(&["/bin/sh", "-c", IDLE]),
            working_dir: Some(WORK_DIR.to_owned()),
            labels: Some(labels()),
            host_config: Some(HostConfig {
                network_mode: Some(network.to_owned()),
                memory: Some(config.memory),
                memory_swap: Some(config.memory), // the same value means no swap
                nano_cpus: Some(config.nano_cpus),
                pids_limit: Some(MAX_PROCESSES),
                security_opt: strings(&["no-new-privileges"]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let id = self
            .0
            .create_container(None, body)
            .await
            .context("creating the container")?
            .id;
        if let Err(error) = self.0.start_container(&id, None).await {
            self.remove_container(&id).await;
            return Err(error).context("starting the container");
        }
        Ok(id)
    }

    pub async fn upload(&self, container: &str, files: &[SourceFile]) -> Result<()> {
        let options = UploadToContainerOptionsBuilder::default().path("/").build();
        let archive = archive(files)?.into();
        self.0
            .upload_to_container(container, Some(options), body_full(archive))
            .await
            .context("copying the files into the container")
    }

    /// Start a program with its input and output attached.
    pub async fn start(&self, container: &str, command: &[&str]) -> Result<Program> {
        self.exec(container, command, None).await
    }

    async fn exec(&self, container: &str, command: &[&str], user: Option<&str>) -> Result<Program> {
        let options = CreateExecOptions {
            cmd: Some(command.to_vec()),
            attach_stdin: Some(true),
            attach_stdout: Some(true),
            attach_stderr: Some(true),
            working_dir: Some(WORK_DIR),
            user,
            ..Default::default()
        };
        let exec_id = self
            .0
            .create_exec(container, options)
            .await
            .context("preparing the program")?
            .id;
        let started = self
            .0
            .start_exec(&exec_id, Some(StartExecOptions::default()))
            .await;
        match started.context("starting the program")? {
            StartExecResults::Attached { output, input } => Ok(Program {
                exec_id,
                output,
                input,
            }),
            StartExecResults::Detached => bail!("Docker did not attach to the program"),
        }
    }

    /// The exit code of a program whose output has ended.
    pub async fn exit_code(&self, exec_id: &str) -> Result<i64> {
        // Docker can report the end of the output just before the exit code.
        for _ in 0..50 {
            let state = self.0.inspect_exec(exec_id).await?;
            if let (Some(false), Some(code)) = (state.running, state.exit_code) {
                return Ok(code);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        bail!("Docker did not report an exit code")
    }

    /// Stop everything in a container and empty it, so that it can be used again.
    /// If this fails, programs may still be running and the container must be removed.
    pub async fn reset(&self, container: &str) -> Result<()> {
        let reset = async {
            // As root, since a program may have changed the permissions of its files.
            let mut program = self
                .exec(container, &["/bin/sh", "-c", RESET], Some("root"))
                .await?;
            while program.output.next().await.transpose()?.is_some() {}
            let code = self.exit_code(&program.exec_id).await?;
            ensure!(code == 0, "resetting the container failed with code {code}");
            Ok(())
        };
        timeout(RESET_TIMEOUT, reset)
            .await
            .context("resetting the container took too long")?
    }

    pub async fn remove_container(&self, container: &str) {
        let options = RemoveContainerOptionsBuilder::default()
            .force(true)
            .v(true)
            .build();
        log_failure(
            "container",
            container,
            self.0.remove_container(container, Some(options)).await,
        );
    }

    pub async fn remove_network(&self, network: &str) {
        log_failure("network", network, self.0.remove_network(network).await);
    }

    /// Remove every container and network of this server, whoever they belong to.
    pub async fn remove_everything(&self) -> Result<()> {
        let filters = HashMap::from([("label", vec![LABEL])]);
        let options = ListContainersOptionsBuilder::default()
            .all(true)
            .filters(&filters)
            .build();
        let containers = self.0.list_containers(Some(options)).await?;
        let ids: Vec<_> = containers
            .into_iter()
            .filter_map(|container| container.id)
            .collect();
        join_all(ids.iter().map(|id| self.remove_container(id))).await;

        let options = ListNetworksOptionsBuilder::default()
            .filters(&filters)
            .build();
        let networks = self.0.list_networks(Some(options)).await?;
        let names: Vec<_> = networks
            .into_iter()
            .filter_map(|network| network.name)
            .collect();
        join_all(names.iter().map(|name| self.remove_network(name))).await;
        Ok(())
    }
}

fn log_failure(kind: &str, name: &str, result: Result<(), ApiError>) {
    match result {
        Ok(())
        | Err(ApiError::DockerResponseServerError {
            status_code: 404, ..
        }) => {}
        Err(error) => tracing::error!("could not remove {kind} {name}: {error}"),
    }
}

/// Pack the files as a tar archive, to be unpacked in the root folder. Everything is
/// writable for all, because the files belong to root while the program runs as
/// another user. That includes the work folder itself: whether the user may write to
/// it otherwise depends on which of Docker's builders made the image.
fn archive(files: &[SourceFile]) -> Result<Vec<u8>> {
    let mut tar = tar::Builder::new(Vec::new());
    let paths: Vec<String> = files
        .iter()
        .map(|file| format!("{}/{}", WORK_DIR.trim_start_matches('/'), file.path))
        .collect();
    let mut folders: Vec<&str> = paths
        .iter()
        .flat_map(|path| path.match_indices('/').map(|(end, _)| &path[..end]))
        .collect();
    folders.sort_unstable();
    folders.dedup();

    for folder in folders {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_mode(0o777);
        header.set_size(0);
        tar.append_data(&mut header, folder, std::io::empty())?;
    }
    for (path, file) in paths.iter().zip(files) {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o666);
        header.set_size(file.content.len() as u64);
        tar.append_data(&mut header, path, file.content.as_bytes())?;
    }
    Ok(tar.into_inner()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archives_folders_before_the_files_in_them() {
        let files = ["a/b/one.py", "main.py", "a/two.py"].map(|path| SourceFile {
            path: path.into(),
            content: "é".into(),
            to_be_exec: false,
        });
        let bytes = archive(&files).unwrap();
        let mut tar = tar::Archive::new(bytes.as_slice());
        let entries: Vec<_> = tar
            .entries()
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let path = entry.path().unwrap().display().to_string();
                (path, entry.header().mode().unwrap(), entry.size())
            })
            .collect();
        let expected = [
            ("app", 0o777, 0),
            ("app/a", 0o777, 0),
            ("app/a/b", 0o777, 0),
            ("app/a/b/one.py", 0o666, 2),
            ("app/main.py", 0o666, 2),
            ("app/a/two.py", 0o666, 2),
        ];
        assert_eq!(
            entries,
            expected.map(|(path, mode, size)| (path.to_owned(), mode, size))
        );
    }
}
