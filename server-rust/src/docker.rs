//! Everything the server asks of Docker.

use std::{collections::HashMap, pin::Pin, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use bollard::{
    Docker as Api, body_full,
    container::LogOutput,
    errors::Error as ApiError,
    exec::{CreateExecOptions, StartExecOptions, StartExecResults},
    models::{
        ContainerCreateBody, HostConfig, Ipam, IpamConfig, NetworkConnectRequest,
        NetworkCreateRequest, NetworkDisconnectRequest,
    },
    query_parameters::{
        InspectImageOptions, ListContainersOptionsBuilder, ListNetworksOptionsBuilder,
        RemoveContainerOptionsBuilder, UploadToContainerOptionsBuilder,
    },
};
use futures_util::{Stream, StreamExt, future::join_all};
use tokio::{io::AsyncWrite, sync::Mutex, time::timeout};

use crate::{
    config::{Config, Runtime},
    files::SourceFile,
    language::Language,
    subnets::Subnets,
};

/// The first version with isolated networks.
const OLDEST_VERSION: u32 = 28;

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
/// The same without deleting anything.
const END_PROGRAMS: &str = "kill -9 -1; true";
/// How long these and other short commands may take.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(5);

/// Says what a container is for: `program`, `database`, `notebook` or `address`.
const ROLE_LABEL: &str = "coderunner.role";
const ADDRESS: &str = "address";

/// Starts the network of a container that shares the address of another one.
const SHARED: &str = "container:";

/// Frees the port of a program as soon as the program ends. Otherwise a server that is
/// started again soon after often fails with "Address already in use".
const FREE_PORTS: (&str, &str) = ("net.ipv4.tcp_max_tw_buckets", "0");

/// Offline, a program should learn soon that a name cannot be looked up. By default, those
/// in Java and JavaScript would wait for 5 seconds.
const LOOKUPS: [&str; 2] = ["timeout:2", "attempts:2"];

/// Settings of a network that leads nowhere, not even to this machine.
const ISOLATED: &[(&str, &str)] = &[("com.docker.network.bridge.gateway_mode_ipv4", "isolated")];
/// Settings of the network that leads to the internet: its containers cannot reach each other.
const INTERNET: &[(&str, &str)] = &[("com.docker.network.bridge.enable_icc", "false")];

/// Addresses that are not on the internet, but may be in the college.
const NOT_INTERNET: &str = "0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8, 169.254.0.0/16, \
    172.16.0.0/12, 192.0.0.0/24, 192.168.0.0/16, 198.18.0.0/15, 224.0.0.0/3";

/// Succeeds once the firewall is there.
const AWAIT_FIREWALL: &str = "for i in $(seq 40); do \
    nft list table inet coderunner >/dev/null 2>&1 && exit; sleep 0.1; done; exit 1";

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

/// The network of a session.
pub struct Network {
    pub name: String,
    subnet: String,
}

/// A container that holds an address for others, see `create_address`.
pub struct Address {
    container: String,
    /// Whether it is connected to the internet. Locked while that changes, and `None` if
    /// the last change failed, since Docker may have made it all the same.
    online: Mutex<Option<bool>>,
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
        let version = api.version().await?.version.unwrap_or_default();
        let major = version.split('.').next().and_then(|n| n.parse().ok());
        ensure!(
            major.is_none_or(|major: u32| major >= OLDEST_VERSION),
            "Docker {version} is too old, CodeRunner needs version {OLDEST_VERSION} or newer"
        );
        // Any starting point will do, as long as two servers do not share it.
        let start = std::process::id() as usize;
        Ok(Self {
            api,
            owner: format!("rust-{}", config.port),
            subnets: Arc::new(Subnets::new(config.subnet_pools, start)?),
            config,
        })
    }

    fn labels(&self) -> HashMap<String, String> {
        HashMap::from([(LABEL.to_owned(), self.owner.clone())])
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

    /// Check that programs can be kept away from the college network. Better now than
    /// when the first student presses Run.
    pub async fn check_network(&self) -> Result<()> {
        let image = &self.config.network_image;
        let found = self.api.inspect_image(image, None::<InspectImageOptions>);
        found.await.with_context(|| {
            format!("the image {image} has not been built, run ./setup.sh first")
        })?;
        let container = self.create_holder("none", "127.0.0.0/8").await?;
        let ready = self.script(&container, AWAIT_FIREWALL, None).await;
        self.remove_container(&container).await;
        ready.context("the firewall for programs does not work on this machine")
    }

    /// Create the network that a session's containers share with each other only.
    pub async fn create_network(&self, session: &str) -> Result<Network> {
        let name = format!("coderunner-{}-{session}", self.owner);
        for _ in 0..SUBNET_ATTEMPTS {
            let subnet = self.subnets.take(&name).context("all subnets are in use")?;
            match self.create_bridge(&name, &subnet, true, ISOLATED).await {
                Ok(()) => return Ok(Network { name, subnet }),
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

    /// Create the network that leads to the internet, unless it is there already.
    pub async fn create_internet(&self) -> Result<()> {
        let name = self.internet();
        for subnet in self.subnets.internet() {
            match self.create_bridge(&name, &subnet, false, INTERNET).await {
                Ok(()) => return Ok(()),
                Err(error) if error.to_string().contains("already exists") => return Ok(()),
                Err(error) if error.to_string().contains("overlap") => {}
                Err(error) => return Err(error).context("creating the way to the internet"),
            }
        }
        bail!("creating the way to the internet: other networks use all the subnets for it")
    }

    /// The name of that network.
    fn internet(&self) -> String {
        format!("coderunner-{}-internet", self.owner)
    }

    async fn create_bridge(
        &self,
        name: &str,
        subnet: &str,
        internal: bool,
        options: &[(&str, &str)],
    ) -> Result<(), ApiError> {
        let options = options.iter().map(|(k, v)| (k.to_string(), v.to_string()));
        let request = NetworkCreateRequest {
            name: name.to_owned(),
            driver: Some("bridge".to_owned()),
            internal: Some(internal),
            options: Some(options.collect()),
            labels: Some(self.labels()),
            ipam: Some(Ipam {
                config: Some(vec![IpamConfig {
                    subnet: Some(subnet.to_owned()),
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            ..Default::default()
        };
        self.api.create_network(request).await.map(|_| ())
    }

    /// Create a container that does nothing but hold an address on a network. Containers
    /// that use the result as their network share the address, and with it `localhost`,
    /// like the programs on one PC. No program runs in this one, so none can end it.
    pub async fn create_address(&self, network: &Network) -> Result<Address> {
        let container = self.create_holder(&network.name, &network.subnet).await?;
        Ok(Address {
            container,
            online: Mutex::new(Some(false)),
        })
    }

    /// It sets up the firewall at every start, and ends if that fails. Then no program can
    /// start with this address either.
    async fn create_holder(&self, network: &str, subnet: &str) -> Result<String> {
        let runtime = Runtime {
            image: self.config.network_image.clone(),
            memory: 16 << 20,
            nano_cpus: 1_000_000_000, // it needs none, but starts slowly with less
        };
        let firewall = firewall(subnet, &self.config);
        let script = format!("nft -f - <<'END' || exit 1\n{firewall}\nEND\n{IDLE}");
        self.create(ADDRESS, network, &runtime, Some(&script), None)
            .await
    }

    /// The network for a container that shares this address.
    pub async fn share(&self, address: &Address) -> Result<String> {
        let holder = &address.container;
        // Does nothing if it runs. It does not if Docker was restarted in the meantime.
        let started = self.api.start_container(holder, None).await;
        started.context("starting the network")?;
        Ok(format!("{SHARED}{holder}"))
    }

    /// Connect an address to the internet or disconnect it, with all programs that share it.
    pub async fn set_online(&self, address: &Address, wanted: impl Fn() -> bool) -> Result<()> {
        let mut online = address.online.lock().await;
        let on = wanted(); // only now, as it may have changed while this waited
        if *online == Some(on) {
            return Ok(());
        }
        *online = None;
        if on {
            let mut connected = self.connect_to_internet(address).await;
            if is_missing(&connected) {
                // `docker system prune` removes the network while nobody is connected.
                self.create_internet().await?;
                connected = self.connect_to_internet(address).await;
            }
            unless(connected, "already exists").context("connecting to the internet")?;
        } else {
            let request = NetworkDisconnectRequest {
                container: address.container.clone(),
                force: Some(true),
            };
            let network = self.internet();
            let disconnected = self.api.disconnect_network(&network, request).await;
            // Without the network there is no way to the internet either.
            if !is_missing(&disconnected) {
                unless(disconnected, "is not connected")
                    .context("disconnecting from the internet")?;
            }
        }
        *online = Some(on);
        Ok(())
    }

    async fn connect_to_internet(&self, address: &Address) -> Result<(), ApiError> {
        let request = NetworkConnectRequest {
            container: address.container.clone(),
            ..Default::default()
        };
        self.api.connect_network(&self.internet(), request).await
    }

    pub async fn remove_address(&self, address: &Address) {
        self.remove_container(&address.container).await;
    }

    /// Create and start a container. The network is set at creation: connecting it
    /// afterwards would leave the container on Docker's shared default bridge as well.
    pub async fn create_container(&self, network: &str, language: Language) -> Result<String> {
        let runtime = self.config.runtime(language);
        match language {
            // The image starts the database, and does not need root for it.
            Language::Sql => {
                let user = Some("postgres");
                self.create("database", network, runtime, None, user).await
            }
            _ => {
                self.create("program", network, runtime, Some(IDLE), None)
                    .await
            }
        }
    }

    pub async fn create_notebook_container(&self, network: &str) -> Result<String> {
        let runtime = &self.config.notebook;
        self.create("notebook", network, runtime, Some(IDLE), None)
            .await
    }

    /// `script` replaces what the image would start.
    async fn create(
        &self,
        role: &str,
        network: &str,
        runtime: &Runtime,
        script: Option<&str>,
        user: Option<&str>,
    ) -> Result<String> {
        let mut labels = self.labels();
        labels.insert(ROLE_LABEL.to_owned(), role.to_owned());
        // Docker accepts network settings only for the container that has the address.
        let has_address = !network.starts_with(SHARED);
        let (setting, value) = FREE_PORTS;
        let sysctls = has_address.then(|| HashMap::from([(setting.to_owned(), value.to_owned())]));
        // Holding an address takes no rights but those for the firewall.
        let is_address = role == ADDRESS;
        let body = ContainerCreateBody {
            image: Some(runtime.image.clone()),
            entrypoint: script.and_then(|script| strings(&["/bin/sh", "-c", script])),
            user: user.map(str::to_owned),
            working_dir: Some(WORK_DIR.to_owned()),
            labels: Some(labels),
            host_config: Some(HostConfig {
                network_mode: Some(network.to_owned()),
                memory: Some(runtime.memory),
                memory_swap: Some(runtime.memory), // the same value means no swap
                nano_cpus: Some(runtime.nano_cpus),
                pids_limit: Some(MAX_PROCESSES),
                security_opt: strings(&["no-new-privileges"]),
                cap_drop: is_address.then(|| vec!["ALL".to_owned()]),
                cap_add: is_address.then(|| vec!["NET_ADMIN".to_owned()]),
                sysctls,
                dns_options: has_address.then(|| LOOKUPS.map(str::to_owned).to_vec()),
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
        // As root, since a program may have changed the permissions of its files.
        self.script(container, RESET, Some("root"))
            .await
            .context("resetting the container")
    }

    /// Stop everything in a container, but keep the files.
    pub async fn end_programs(&self, container: &str) -> Result<()> {
        self.script(container, END_PROGRAMS, Some("root"))
            .await
            .context("ending the programs")
    }

    /// Do what Ctrl+C does in a terminal, to a program and those it started.
    pub async fn interrupt(&self, container: &str, pid: u32) -> Result<()> {
        // Some shells accept no other way to write this.
        self.script(container, &format!("kill -INT -{pid}"), None)
            .await
            .context("interrupting the program")
    }

    /// Run a short shell script to the end.
    async fn script(&self, container: &str, script: &str, user: Option<&str>) -> Result<()> {
        let run = async {
            let command = ["/bin/sh", "-c", script];
            let mut program = self.exec(container, &command, user).await?;
            while program.output.next().await.transpose()?.is_some() {}
            let code = self.exit_code(&program.exec_id).await?;
            ensure!(code == 0, "failed with code {code}");
            Ok(())
        };
        timeout(SCRIPT_TIMEOUT, run)
            .await
            .context("took too long")?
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

/// Rules for `nft`: programs may talk to each other and to the internet, but not to the
/// college network, to this machine or to other users, whose addresses are not on the
/// internet either. `subnet` is the user's own.
fn firewall(subnet: &str, config: &Config) -> String {
    let pools = config.subnet_pools.iter().map(|pool| pool.network());
    let college = config.allowed_networks.0.iter().copied();
    // If everybody may use the server, that does not tell where the college is.
    let college = college.filter(|network| !network.is_everything());
    let mut refused = String::new();
    for network in pools.chain(college) {
        refused += &format!("    ip daddr {network} reject with icmp type admin-prohibited\n");
    }
    format!(
        "table inet coderunner {{
  chain output {{
    type filter hook output priority 0; policy accept;
    oif lo accept
    ip daddr {subnet} accept
    meta l4proto {{ tcp, udp }} th dport 53 accept comment \"to look up names\"
    ip daddr {{ {NOT_INTERNET} }} reject with icmp type admin-prohibited
{refused}    meta nfproto ipv6 reject
  }}
}}"
    )
}

fn is_missing(result: &Result<(), ApiError>) -> bool {
    let status = match result {
        Err(ApiError::DockerResponseServerError { status_code, .. }) => *status_code,
        _ => return false,
    };
    status == 404
}

/// Accept an error that says that everything is already as it should be.
fn unless(result: Result<(), ApiError>, fine: &str) -> Result<(), ApiError> {
    match result {
        Err(error) if error.to_string().contains(fine) => Ok(()),
        result => result,
    }
}

/// Whether something is gone, be it now or already before.
fn log_failure(kind: &str, name: &str, result: Result<(), ApiError>) -> bool {
    match result {
        Ok(()) => true,
        missing if is_missing(&missing) => true,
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
        .chain([WORK_DIR.trim_start_matches('/')]) // even if there are no files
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
        assert!(archive(&[]).unwrap().starts_with(b"app"));
    }
}
