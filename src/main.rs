mod connection;
mod store;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use dcb_http_gateway::{ServerOptions, Software};

use connection::Target;
use store::Tephra;

/// Offers the DCB HTTP API in front of Tephra.
#[derive(Parser)]
#[command(version)]
struct Options {
    /// Where Tephra listens, as host:port
    #[arg(long, env = "DCB_HTTP_TEPHRA", default_value = "127.0.0.1:9000")]
    tephra: String,

    /// Token that Tephra asks for
    #[arg(long, env = "DCB_HTTP_TEPHRA_TOKEN", hide_env_values = true)]
    tephra_token: Option<String>,

    /// Connect to Tephra with TLS
    #[arg(long, env = "DCB_HTTP_TEPHRA_TLS")]
    tephra_tls: bool,

    /// PEM file of the certificate authority that signed Tephra's certificate,
    /// instead of those the system trusts. Implies TLS
    #[arg(long, env = "DCB_HTTP_TEPHRA_CA")]
    tephra_ca: Option<PathBuf>,

    /// Seconds to wait for an answer of Tephra
    #[arg(long, env = "DCB_HTTP_TEPHRA_TIMEOUT", default_value_t = 10)]
    tephra_timeout: u64,

    #[command(flatten)]
    server: ServerOptions,
}

#[tokio::main]
async fn main() -> ExitCode {
    let options = Options::parse();
    let target = Target {
        address: options.tephra,
        token: options.tephra_token,
        tls: options.tephra_tls || options.tephra_ca.is_some(),
        ca_path: options.tephra_ca,
        timeout: Duration::from_secs(options.tephra_timeout.max(1)),
    };
    let gateway = Software { name: env!("CARGO_PKG_NAME"), version: env!("CARGO_PKG_VERSION") };
    dcb_http_gateway::run(gateway, options.server, Tephra::connect(target)).await
}
