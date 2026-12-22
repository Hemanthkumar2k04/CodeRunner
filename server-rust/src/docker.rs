//! Everything the server asks of Docker.

use std::{collections::HashMap, pin::Pin, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use bollard::{
    Docker as Api, body_full,
    container::LogOutput,
    errors::Error as ApiError,
    exec::{CreateExecOptions, StartExecOptions, StartExecResults},
    models::{ContainerCreateBody, HostConfig, Ipam, IpamConfig, NetworkCreateRequest},
    query_parameters::{
        InspectImageOptions, ListContainersOptionsBuilder, ListNetworksOptionsBuilder,
        RemoveContainerOptionsBuilder, UploadToContainerOptionsBuilder,
    },
};
use futures_util::{Stream, StreamExt, future::join_all};
use tokio::{io::AsyncWrite, time::timeout};

use crate::{config::Config, files::SourceFile, language::Language, subnets::Subnets};

/// Marks what belongs to this server, together with its port. That way several
/// servers can run on one machine without deleting each other's containers.
const LABEL: &str = "coderunner.server";

const WORK_DIR: &str = "/app";

/// Keeps a container alive between runs. A loop, because `reset` kills the `sleep`,
/// and a shell, because it also collects processes that a program left behind.
const IDLE: &str = "while :; do sleep 86400; done";

/// Kills every process except the first one, then deletes the files of the last run.
/// In a database container the first one is the database, which recovers by itself and
/// keeps its tables.
const RESET: &str = "kill -9 -1; find /app /tmp -mindepth 1 -delete";
const RESET_TIMEOUT: Duration = Duration::from_secs(5);

/// Threads and processes per container, so a fork bomb cannot take the host down.
const MAX_PROCESSES: i64 = 256;

/// How many subnets to try before giving up on creating a network.
const SUBNET_ATTEMPTS: usize = 50;

#[derive(Clone)]
pub struct Docker {
    api: Api,
    /// The value of the label, and the start of the name of each network.
    owner: String,
    config: Arc<Config>,
    subnets: Arc<Subnets>,
}

/// A program running in a container.
pub struct Program {
    pub exec_id: String,
    pub output: Pin<Box<dyn Stream<Item = Result<LogOutput, ApiError>> + Send>>,
    pub input: Pin<Box<dyn AsyncWrite + Send>>,
}

fn strings(values: &[&str]) -> Option<Vec<String>> {
    Some(values.iter().map(|value| (*value).to_owned()).collect())
}

impl Docker {
    pub async fn connect(config: Arc<Config>) -> Result<Self> {
        let api = Api::connect_with_current_context().or_else(|_| Api::connect_with_defaults())?;
        api.ping()
            .await
            .context("cannot reach Docker; is it running, and may this user access it?")?;
        // Any starting point will do, as long as two servers do not share it.
        let start = std::process::id() as usize;
        Ok(Self {
            api,
            owner: format!("rust-{}", config.port),
            subnets: Arc::new(Subnets::new(config.subnet_pools, start)?),
            config,
        })
    }

    fn labels(&self) -> Option<HashMap<String, String>> {
        Some(HashMap::from([(LABEL.to_owned(), self.owner.clone())]))
    }

    /// The languages whose image has not been built.
    pub async fn missing_images(&self) -> Vec<&str> {
        let images = Language::ALL.map(|language| self.config.runtime(language).image.as_str());
        let mut missing = Vec::new();
        for image in images {
            if self
                .api
                .inspect_image(image, None::<InspectImageOptions>)
                .await
                .is_err()
            {
                missing.push(image);
            }
        }
        missing
    }

    /// Create the network that a session's containers share with each other only.
    pub async fn create_network(&self, session: &str) -> Result<String> {
        let name = format!("coderunner-{}-{session}", self.owner);
        for _ in 0..SUBNET_ATTEMPTS {
            let subnet = self.subnets.take(&name).context("all subnets are in use")?;
            let request = NetworkCreateRequest {
                name: name.clone(),
                driver: Some("bridge".to_owned()),
                labels: self.labels(),
                ipam: Some(Ipam {
                    config: Some(vec![IpamConfig {
                        subnet: Some(subnet),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }),
                ..Default::default()
            };
            match self.api.create_network(request).await {
                Ok(_) => return Ok(name),
                Err(error) => {
                    self.subnets.give_back(&name);
                    // Something else on this machine uses the addresses.
                    if !error.to_string().contains("overlap") {
                        return Err(error).context("creating the network");
                    }
                }
            }
        }
        bail!("creating the network: other networks use all the subnets that were tried")
    }

    /// Create and start a container. The network is set at creation: connecting it
    /// afterwards would leave the container on Docker's shared default bridge as well.
    pub async fn create_container(&self, network: &str, language: Language) -> Result<String> {
        let runtime = self.config.runtime(language);
        let (entrypoint, user) = match language {
            // The image starts the database, and does not need root for it.
            Language::Sql => (None, Some("postgres".to_owned())),
            _ => (strings(&["/bin/sh", "-c", IDLE]), None),
        };
        let body = ContainerCreateBody {
            image: Some(runtime.image.clone()),
            entrypoint,
            user,
            working_dir: Some(WORK_DIR.to_owned()),
            labels: self.labels(),
            host_config: Some(HostConfig {
                network_mode: Some(network.to_owned()),
                memory: Some(runtime.memory),
                memory_swap: Some(runtime.memory), // the same value means no swap
                nano_cpus: Some(self.config.nano_cpus),
                pids_limit: Some(MAX_PROCESSES),
                security_opt: strings(&["no-new-privileges"]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let id = self
            .api
            .create_container(None, body)
            .await
            .context("creating the container")?
            .id;
        if let Err(error) = self.api.start_container(&id, None).await {
            self.remove_container(&id).await;
            return Err(error).context("starting the container");
        }
        Ok(id)
    }

    pub async fn upload(&self, container: &str, files: &[SourceFile]) -> Result<()> {
        let options = UploadToContainerOptionsBuilder::default().path("/").build();
        let archive = archive(files)?.into();
        self.api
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
            .api
            .create_exec(container, options)
            .await
            .context("preparing the program")?
            .id;
        let started = self
            .api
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
            let state = self.api.inspect_exec(exec_id).await?;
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
            self.api.remove_container(container, Some(options)).await,
        );
    }

    pub async fn remove_network(&self, network: &str) {
        let result = self.api.remove_network(network).await;
        if log_failure("network", network, result) {
            self.subnets.give_back(network);
        }
    }

    /// Remove every container and network of this server, whoever they belong to.
    pub async fn remove_everything(&self) -> Result<()> {
        let label = format!("{LABEL}={}", self.owner);
        let filters = HashMap::from([("label", vec![label])]);
        let options = ListContainersOptionsBuilder::default()
            .all(true)
            .filters(&filters)
            .build();
        let containers = self.api.list_containers(Some(options)).await?;
        let ids: Vec<_> = containers
            .into_iter()
            .filter_map(|container| container.id)
            .collect();
        join_all(ids.iter().map(|id| self.remove_container(id))).await;

        let options = ListNetworksOptionsBuilder::default()
            .filters(&filters)
            .build();
        let networks = self.api.list_networks(Some(options)).await?;
        let names: Vec<_> = networks
            .into_iter()
            .filter_map(|network| network.name)
            .collect();
        join_all(names.iter().map(|name| self.remove_network(name))).await;
        Ok(())
    }
}

/// Whether something is gone, be it now or already before.
fn log_failure(kind: &str, name: &str, result: Result<(), ApiError>) -> bool {
    match result {
        Ok(())
        | Err(ApiError::DockerResponseServerError {
            status_code: 404, ..
        }) => true,
        Err(error) => {
            tracing::error!("could not remove {kind} {name}: {error}");
            false
        }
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
