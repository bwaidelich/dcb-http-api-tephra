//! The connection to Tephra. Tephra's client does not reconnect by itself, and
//! a request on a connection that was closed can wait forever. So this notices
//! when the connection is gone, and opens another for the next request.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dcb_http_gateway::StoreError;
use futures_util::StreamExt;
use tephra_client::{AsyncClient, AsyncClientConfig, ClientError, ErrorCode, Position, Query, tls};
use tokio::sync::Mutex;
use tokio::task::AbortHandle;
use tokio::time::timeout;

/// How many sockets reads and subscriptions share. Tephra allows 64
/// subscriptions on each, unless it is configured otherwise.
pub const BULK_SOCKETS: usize = 4;

pub struct Target {
    /// `host:port`
    pub address: String,
    pub token: Option<String>,
    pub tls: bool,
    pub ca_path: Option<PathBuf>,
    pub timeout: Duration,
}

impl Target {
    async fn connect(&self) -> Result<AsyncClient, String> {
        let (host, _) = self.address.rsplit_once(':').ok_or("the address has to be host:port")?;
        let config =
            AsyncClientConfig { auth_token: self.token.clone(), bulk_connections: BULK_SOCKETS, ..Default::default() };
        let client = if self.tls {
            let tls = match &self.ca_path {
                Some(path) => tls::config_with_custom_ca(path),
                None => tls::config_with_native_roots(),
            };
            let name = host.trim_start_matches('[').trim_end_matches(']');
            let tls = tls.map_err(|error| error.to_string())?;
            AsyncClient::connect_tls_with(&self.address, name, tls, config).await
        } else {
            AsyncClient::connect_with(&self.address, config).await
        };
        client.map_err(|error| error.to_string())
    }
}

pub struct Connection {
    pub client: AsyncClient,
    timeout: Duration,
    usable: Arc<AtomicBool>,
    watcher: AbortHandle,
}

impl Connection {
    async fn open(target: &Target) -> Result<Self, StoreError> {
        let client = match timeout(target.timeout, target.connect()).await {
            Ok(client) => client.map_err(StoreError::Unavailable)?,
            Err(_) => return Err(no_answer(target.timeout)),
        };
        let usable = Arc::new(AtomicBool::new(true));
        // A subscription to nothing. It only ever ends with its connection.
        let mut nothing = client.subscribe(Query::items([]), Position::ZERO).await;
        let watched = usable.clone();
        let watcher = tokio::spawn(async move {
            while let Some(Ok(_)) = nothing.next().await {}
            watched.store(false, Ordering::Relaxed);
        });
        Ok(Self { client, timeout: target.timeout, usable, watcher: watcher.abort_handle() })
    }

    /// Waits for an answer, but not forever. If the connection is to blame for
    /// a failure, it is not used again.
    pub async fn answer<T>(&self, call: impl Future<Output = Result<T, ClientError>>) -> Result<T, ClientFailure> {
        let failure = match timeout(self.timeout, call).await {
            Ok(Ok(answer)) => return Ok(answer),
            Ok(Err(error)) => ClientFailure::Error(error),
            Err(_) => ClientFailure::NoAnswer(self.timeout),
        };
        let refused =
            matches!(&failure, ClientFailure::Error(ClientError::Server { code, .. }) if *code != ErrorCode::Shutdown);
        if !refused {
            self.usable.store(false, Ordering::Relaxed);
        }
        Err(failure)
    }
}

impl Drop for Connection {
    /// The watcher would keep the sockets open.
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

pub enum ClientFailure {
    Error(ClientError),
    NoAnswer(Duration),
}

impl From<ClientFailure> for StoreError {
    fn from(failure: ClientFailure) -> Self {
        let error = match failure {
            ClientFailure::Error(error) => error,
            ClientFailure::NoAnswer(timeout) => return no_answer(timeout),
        };
        match error {
            ClientError::Server { code: ErrorCode::Conflict, .. } => Self::ConditionFailed,
            ClientError::Server { code: ErrorCode::TooLarge, message, .. } => Self::TooLarge(message),
            ClientError::Server { code: ErrorCode::BadRequest, message, .. } => Self::Invalid(message),
            ClientError::Server { code: ErrorCode::AfterBeyondTip, .. } => {
                Self::Invalid("the condition's after is later than the last event".into())
            }
            other => Self::Unavailable(other.to_string()),
        }
    }
}

fn no_answer(timeout: Duration) -> StoreError {
    StoreError::Unavailable(format!("no answer within {timeout:?}"))
}

/// The current connection, replaced once it is no longer usable.
pub struct Connections {
    target: Target,
    current: Mutex<Option<Arc<Connection>>>,
}

impl Connections {
    pub fn new(target: Target) -> Self {
        Self { target, current: Mutex::new(None) }
    }

    pub async fn get(&self) -> Result<Arc<Connection>, StoreError> {
        let mut current = self.current.lock().await;
        if let Some(connection) = current.as_ref().filter(|connection| connection.usable.load(Ordering::Relaxed)) {
            return Ok(connection.clone());
        }
        *current = None;
        Ok(current.insert(Arc::new(Connection::open(&self.target).await?)).clone())
    }
}
