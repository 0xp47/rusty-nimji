use nimji_api::config::ServerConfig;
use nimji_api::routes::build_router;
use nimji_api::state::{AppState, ExtensionConnectionInfo};
use nimji_core::{NimjiClient, SessionManager, load_config};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,nimji_api=debug,nimji_core=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let server_config = Arc::new(ServerConfig::load(&cwd));

    let nimji_config = match load_config(Some(&cwd), None) {
        Ok(cfg) => cfg,
        Err(err) => {
            error!(error = %err, "Failed to load Nimji configuration");
            std::process::exit(1);
        }
    };

    let client = match NimjiClient::new_allow_empty(nimji_config) {
        Ok(c) => c,
        Err(err) => {
            error!(error = %err, "Failed to initialize Nimji HTTP client");
            std::process::exit(1);
        }
    };

    // Ensure image output directories exist so ServeDir never errors on startup
    let _ = tokio::fs::create_dir_all(server_config.image_dir.join("generated")).await;
    let _ = tokio::fs::create_dir_all(server_config.image_dir.join("searched")).await;

    let sessions = Arc::new(match &server_config.session_dir {
        Some(dir) => SessionManager::with_directory(dir),
        None => SessionManager::in_memory(),
    });

    // Startup auth verification (non-fatal so the server can receive credentials from the extension)
    if !client.has_credentials().await {
        warn!(
            "No Gemini credentials in .env yet — connect the Rusty Nimji browser extension (POST /api/v1/extension/sync) or populate .env"
        );
    } else {
        let auth_status = client.check_session().await;
        if auth_status.signed_in {
            info!(
                bl = auth_status.bl_param.as_deref().unwrap_or("unknown"),
                "Gemini session verified: signed in (full chat, search, vision, and /draw ready)"
            );
        } else {
            warn!(
                reason = auth_status.reason.as_deref().unwrap_or("unknown"),
                "Gemini session is NOT signed in — /api/v1/images/generate requires fresh signed-in cookies"
            );
        }
    }

    let _keepalive_handle = if server_config.keepalive_enabled {
        info!(
            interval_minutes = server_config.keepalive_interval_minutes,
            "Starting background keepalive (RotateCookies + batchexecute)"
        );
        Some(client.spawn_keepalive(Duration::from_secs(
            server_config.keepalive_interval_minutes * 60,
        )))
    } else {
        None
    };

    let state = AppState {
        client,
        sessions,
        server_config: Arc::clone(&server_config),
        extension: Arc::new(RwLock::new(ExtensionConnectionInfo::default())),
    };

    let app = build_router(state);
    let addr = server_config.bind_addr();

    let listener = match TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(err) => {
            error!(addr = %addr, error = %err, "Failed to bind TCP listener");
            std::process::exit(1);
        }
    };

    info!(
        addr = %addr,
        api_key_protected = server_config.api_key.is_some(),
        image_dir = %server_config.image_dir.display(),
        "rusty-nimji API server listening"
    );

    if let Err(err) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
    {
        error!(error = %err, "HTTP server exited with error");
        std::process::exit(1);
    }

    info!("rusty-nimji API server shut down cleanly");
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    info!("Shutdown signal received, stopping server...");
}
