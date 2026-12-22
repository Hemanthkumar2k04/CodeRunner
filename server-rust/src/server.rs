//! What all connections share.

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::future::join_all;
use tokio::time::sleep;

use crate::{
    config::Config,
    docker::Docker,
    queue::Queue,
    rate::RateLimit,
    session::{Session, Visitor, lock},
};

/// How often to look for containers that have not been used for a while.
const CLEANUP_INTERVAL: Duration = Duration::from_secs(30);

pub struct Server {
    pub config: Arc<Config>,
    pub docker: Docker,
    pub queue: Queue,
    pub api_rate: RateLimit<IpAddr>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
}

impl Server {
    pub fn new(config: Arc<Config>, docker: Docker) -> Self {
        Self {
            queue: Queue::new(config.max_running, config.max_waiting),
            api_rate: RateLimit::new(config.api_rate, Duration::from_secs(60)),
            sessions: Mutex::default(),
            config,
            docker,
        }
    }

    pub fn open(self: &Arc<Self>, id: String, visitor: Visitor) -> Arc<Session> {
        let session = Arc::new(Session::new(id.clone(), visitor, self.clone()));
        lock(&self.sessions).insert(id, session.clone());
        session
    }

    pub async fn close(&self, session: &Session) {
        session.close().await;
        lock(&self.sessions).remove(session.id());
    }

    fn sessions(&self) -> Vec<Arc<Session>> {
        lock(&self.sessions).values().cloned().collect()
    }

    pub async fn close_all(&self) {
        let sessions = self.sessions();
        join_all(sessions.iter().map(|session| self.close(session))).await;
    }

    /// Keep removing containers that nobody has used for a while. Never returns.
    pub async fn remove_unused(&self) {
        let interval = CLEANUP_INTERVAL.min(self.config.container_ttl);
        loop {
            sleep(interval.max(Duration::from_secs(1))).await;
            let sessions = self.sessions();
            join_all(sessions.iter().map(|session| session.remove_unused())).await;
        }
    }
}
