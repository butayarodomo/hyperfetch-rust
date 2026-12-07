//! Unified ShareResolver plugin trait/registry and implementations for:
//! Gofile, Pixeldrain (files & albums), Google Drive, MediaFire, GitHub Releases, and Hugging Face.

pub mod gofile;
pub mod hosts;

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use reqwest::Client;
use tokio_util::sync::CancellationToken;

pub use gofile::{
    compute_website_token, is_gofile_host, is_share_url as is_gofile_share_url, GofileResolver,
    DEFAULT_GOFILE_API_BASE, DEFAULT_GOFILE_USER_AGENT, DEFAULT_GOFILE_WT_SALT,
};
pub use hosts::{
    GitHubReleasesResolver, GoogleDriveResolver, HuggingFaceResolver, MediaFireResolver,
    PixeldrainResolver,
};

/// Single resolved downloadable file produced by a [`ShareResolver`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedFile {
    pub name: String,
    pub relative_path: String,
    pub size: i64,
    pub expected_hash: Option<String>,
    pub direct_url: String,
    pub headers: Vec<(String, String)>,
}

impl ResolvedFile {
    pub fn display_name(&self) -> String {
        if self.relative_path.trim().is_empty() {
            self.name.clone()
        } else {
            format!(
                "{}/{}",
                self.relative_path.trim_matches(['/', '\\']),
                self.name
            )
        }
    }
}

/// Resolution result for a share URL (may contain 1 or multiple files).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolveResult {
    pub provider: String,
    pub source_url: String,
    pub title: String,
    pub files: Vec<ResolvedFile>,
}

/// Execution context passed to resolvers (supports mock API roots & cancellation).
#[derive(Clone, Debug)]
pub struct ResolveContext {
    pub client: Client,
    pub app_dir: PathBuf,
    pub gofile_api_base: String,
    pub gofile_token: Option<String>,
    pub gofile_wt_salt: String,
    pub pixeldrain_api_base: String,
    pub github_api_base: String,
    pub cancel: CancellationToken,
}

impl ResolveContext {
    pub fn new(client: Client, app_dir: PathBuf) -> Self {
        Self {
            client,
            app_dir,
            gofile_api_base: DEFAULT_GOFILE_API_BASE.to_string(),
            gofile_token: None,
            gofile_wt_salt: DEFAULT_GOFILE_WT_SALT.to_string(),
            pixeldrain_api_base: "https://pixeldrain.com".to_string(),
            github_api_base: "https://api.github.com".to_string(),
            cancel: CancellationToken::new(),
        }
    }
}

pub type ResolveFuture<'a> = Pin<Box<dyn Future<Output = Result<ResolveResult, String>> + Send + 'a>>;

/// Plugin trait implemented by all share-link resolvers.
pub trait ShareResolver: Send + Sync {
    fn name(&self) -> &'static str;
    fn can_resolve(&self, url: &str) -> bool;
    fn resolve<'a>(&'a self, url: &'a str, ctx: &'a ResolveContext) -> ResolveFuture<'a>;
}

/// Registry holding ordered [`ShareResolver`] plugins.
#[derive(Clone, Default)]
pub struct ResolverRegistry {
    resolvers: Vec<Arc<dyn ShareResolver>>,
}

impl ResolverRegistry {
    pub fn new() -> Self {
        Self {
            resolvers: Vec::new(),
        }
    }

    pub fn register<R: ShareResolver + 'static>(&mut self, resolver: R) {
        self.resolvers.push(Arc::new(resolver));
    }

    pub fn default_registry() -> Self {
        let mut reg = Self::new();
        reg.register(GofileResolver);
        reg.register(PixeldrainResolver);
        reg.register(GoogleDriveResolver);
        reg.register(MediaFireResolver);
        reg.register(GitHubReleasesResolver);
        reg.register(HuggingFaceResolver);
        reg
    }

    pub fn can_resolve(&self, url: &str) -> bool {
        self.resolvers.iter().any(|r| r.can_resolve(url))
    }

    pub fn matching_resolver(&self, url: &str) -> Option<&'static str> {
        self.resolvers
            .iter()
            .find(|r| r.can_resolve(url))
            .map(|r| r.name())
    }

    pub async fn resolve(&self, url: &str, ctx: &ResolveContext) -> Result<ResolveResult, String> {
        for r in &self.resolvers {
            if r.can_resolve(url) {
                return r.resolve(url, ctx).await;
            }
        }
        Err(format!("No share resolver registered for URL: {url}"))
    }
}
