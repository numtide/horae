//! The upstream seam (spec 027, research R-13): before an operation changes a
//! record, it asks whether another system owns it. The operations don't know
//! which system that is; an implementation registered at startup answers.
//! With none registered, Horae owns everything.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use uuid::Uuid;

use super::{Actor, OpError, Tx};

/// The kinds of record another system may own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entity {
    Client,
    Project,
    Task,
    Person,
    TimeEntry,
    Invoice,
}

impl Entity {
    pub const ALL: [Self; 6] = [
        Self::Client,
        Self::Project,
        Self::Task,
        Self::Person,
        Self::TimeEntry,
        Self::Invoice,
    ];
}

/// What an operation may do with a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Horae owns it: the operation runs as it always has.
    Allow,
    /// Another system owns it and this actor may not change it here.
    ReadOnly(Refusal),
}

/// The stable code and message of a refusal, which every surface maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub message: &'static str,
}

impl Gate {
    /// `Ok` when the operation may go on; a refusal is a conflict carrying
    /// its code as the reason.
    pub fn require(self) -> Result<(), OpError> {
        match self {
            Self::Allow => Ok(()),
            Self::ReadOnly(refusal) => {
                Err(OpError::conflict(refusal.message).with_reason(refusal.code))
            }
        }
    }

    pub fn is_read_only(self) -> bool {
        matches!(self, Self::ReadOnly(_))
    }
}

pub type GateFuture<'a> = Pin<Box<dyn Future<Output = Result<Gate, OpError>> + Send + 'a>>;

/// A system that may own some of Horae's records.
pub trait Upstream: Send + Sync {
    /// Whether `actor` may change `record`, or create one of `entity` when
    /// `record` is `None`.
    fn gate<'a>(
        &'a self,
        tx: &'a mut Tx,
        actor: &'a Actor,
        entity: Entity,
        record: Option<Uuid>,
    ) -> GateFuture<'a>;
}

static REGISTERED: OnceLock<Arc<dyn Upstream>> = OnceLock::new();

/// Registers the process's upstream. The first registration wins, so
/// registering the same implementation again is harmless.
pub fn register(upstream: Arc<dyn Upstream>) {
    let _ = REGISTERED.set(upstream);
}

#[cfg(test)]
tokio::task_local! {
    static SCOPED: Option<Arc<dyn Upstream>>;
}

/// Runs `body` with `upstream` in place of the registered one, so a test can
/// use a fake, or none, while other tests share the process.
#[cfg(test)]
pub async fn scoped<F: Future>(upstream: Option<Arc<dyn Upstream>>, body: F) -> F::Output {
    SCOPED.scope(upstream, body).await
}

fn current() -> Option<Arc<dyn Upstream>> {
    #[cfg(test)]
    if let Ok(scoped) = SCOPED.try_with(Clone::clone) {
        return scoped;
    }
    resolve(&REGISTERED)
}

/// The registered upstream. A test build has no startup to register one, so
/// it falls back to the fixtures' (`testing::upstream`) rather than letting
/// the answer depend on which test ran first.
fn resolve(registered: &OnceLock<Arc<dyn Upstream>>) -> Option<Arc<dyn Upstream>> {
    #[cfg(any(test, feature = "test-support"))]
    registered.get_or_init(crate::testing::upstream);
    registered.get().cloned()
}

/// The registered upstream's answer, or [`Gate::Allow`] when none is
/// registered.
pub async fn gate(
    tx: &mut Tx,
    actor: &Actor,
    entity: Entity,
    record: Option<Uuid>,
) -> Result<Gate, OpError> {
    match current() {
        Some(upstream) => upstream.gate(tx, actor, entity, record).await,
        None => Ok(Gate::Allow),
    }
}

/// Whether new records of some kind are refused, for any signed-in person:
/// the screens disable their New and Start timer actions and say why.
pub async fn refuses_new(tx: &mut Tx, actor: &Actor) -> Result<bool, OpError> {
    for entity in Entity::ALL {
        if gate(tx, actor, entity, None).await?.is_read_only() {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests;
