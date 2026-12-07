use std::sync::Arc;

use sqlx::PgPool;
use tokio::sync::OnceCell;

use crate::plugin::PluginRegistry;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub plugins: Arc<PluginRegistry>,
    /// OIDC provider settings, `None` when running with `DEV_LOGIN` / no OIDC.
    pub oidc: Option<crate::config::OidcConfig>,
    /// Harvest settings from the environment. Resolve the client a request uses
    /// with `importers::harvest::client_settings::resolve`.
    pub harvest: crate::config::HarvestDeployment,
    pub job_policy: crate::config::JobPolicy,
    pub mail: Option<crate::config::MailConfig>,
    /// `HORAE_HARVEST_API`: whether the Harvest-compatible API is served.
    pub harvest_api: bool,
    /// `HORAE_HARVEST_MIRROR`: whether the mirror's kinds run and it may be
    /// turned on.
    pub harvest_mirror: bool,
    /// The running server's version label, set by the binary at startup.
    pub version: String,
    /// OAuth credential lifetimes, for the scheduler's cleanup and approvals.
    pub oauth: crate::config::OAuthConfig,
    /// `HORAE_PUBLIC_URL`, the OAuth issuer; `None` while the authorization
    /// server is off.
    pub public_url: Option<crate::config::PublicUrl>,
}

impl AppState {
    pub fn new(db: PgPool, plugins: Arc<PluginRegistry>) -> Self {
        Self {
            db,
            plugins,
            oidc: None,
            harvest: Default::default(),
            job_policy: crate::config::JobPolicy::default(),
            mail: None,
            harvest_api: false,
            harvest_mirror: false,
            version: String::new(),
            oauth: crate::config::OAuthConfig::default(),
            public_url: None,
        }
    }

    pub fn with_oauth(mut self, oauth: crate::config::OAuthConfig) -> Self {
        self.oauth = oauth;
        self
    }

    pub fn with_public_url(mut self, public_url: Option<crate::config::PublicUrl>) -> Self {
        self.public_url = public_url;
        self
    }

    pub fn with_harvest_api(mut self, enabled: bool) -> Self {
        self.harvest_api = enabled;
        self
    }

    pub fn with_harvest_mirror(mut self, enabled: bool) -> Self {
        self.harvest_mirror = enabled;
        self
    }

    pub fn with_version(mut self, version: String) -> Self {
        self.version = version;
        self
    }

    pub fn with_oidc(mut self, oidc: Option<crate::config::OidcConfig>) -> Self {
        self.oidc = oidc;
        self
    }

    pub fn with_harvest(mut self, harvest: crate::config::HarvestDeployment) -> Self {
        self.harvest = harvest;
        self
    }

    pub fn with_job_policy(mut self, policy: crate::config::JobPolicy) -> Self {
        self.job_policy = policy;
        self
    }

    pub fn with_mail(mut self, mail: Option<crate::config::MailConfig>) -> Self {
        self.mail = mail;
        self
    }
}

// Async-aware singleton: initialised exactly once, inside dioxus's tokio runtime.
static GLOBAL_STATE: OnceCell<AppState> = OnceCell::const_new();

/// Pre-initialise the global state with an already-created pool and plugin registry.
/// Call this in `main` before starting the Axum server so that session and
/// auth handlers share the same pool as server functions.
pub async fn init_state(state: AppState) {
    GLOBAL_STATE.get_or_init(|| async { state }).await;
}

/// Returns a reference to the global AppState.
/// Falls back to lazy initialisation if `init_state` was not called (e.g. in tests).
pub async fn global_state() -> &'static AppState {
    GLOBAL_STATE
        .get_or_init(|| async {
            use crate::config::AppConfig;
            use crate::db;

            let cfg = match AppConfig::from_env() {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!("Failed to read config from env: {e}");
                    std::process::exit(1);
                }
            };

            let pool = match db::create_pool(&cfg.database_url).await {
                Ok(p) => p,
                Err(e) => {
                    tracing::error!("Failed to connect to database: {e}");
                    std::process::exit(1);
                }
            };

            if let Err(e) = db::run_migrations(&pool).await {
                tracing::error!("Failed to run migrations: {e}");
                std::process::exit(1);
            }

            // No version label: only `init_state`, called by the binary, knows it.
            AppState::new(pool, Arc::new(PluginRegistry::empty()))
                .with_job_policy(cfg.job_policy)
                .with_mail(cfg.mail)
                .with_oauth(cfg.oauth)
                .with_public_url(cfg.public_url)
        })
        .await
}
