//! Store write/drain role state machine (`ReadOnly | Writable | Draining`)
//! with atomic CAS transitions and an RAII drain guard so unwinds or failed
//! demotions restore `Writable` and `(ReadOnly, Draining)` is unrepresentable.

use std::sync::atomic::{AtomicU8, Ordering};

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum WriteRole {
    ReadOnly,
    Writable,
    Draining,
}

impl WriteRole {
    const VARIANTS: [Self; 3] = [Self::ReadOnly, Self::Writable, Self::Draining];

    fn from_raw(raw: u8) -> Self {
        Self::VARIANTS
            .get(raw as usize)
            .copied()
            .unwrap_or_else(|| unreachable!("invalid WriteRole discriminant: {raw}"))
    }

    pub(crate) fn is_writer(self) -> bool {
        matches!(self, Self::Writable | Self::Draining)
    }

    pub(crate) fn try_promote(self) -> Result<Self, Self> {
        match self {
            Self::ReadOnly => Ok(Self::Writable),
            Self::Writable | Self::Draining => Err(self),
        }
    }

    pub(crate) fn try_begin_drain(self) -> Result<Self, Self> {
        match self {
            Self::Writable => Ok(Self::Draining),
            Self::ReadOnly | Self::Draining => Err(self),
        }
    }

    pub(crate) fn try_complete_drain(self) -> Result<Self, Self> {
        match self {
            Self::Draining => Ok(Self::ReadOnly),
            Self::ReadOnly | Self::Writable => Err(self),
        }
    }

    pub(crate) fn try_abort_drain(self) -> Result<Self, Self> {
        match self {
            Self::Draining => Ok(Self::Writable),
            Self::ReadOnly | Self::Writable => Err(self),
        }
    }
}

pub(crate) struct AtomicWriteRole(AtomicU8);

impl AtomicWriteRole {
    pub(crate) fn new(role: WriteRole) -> Self {
        Self(AtomicU8::new(role as u8))
    }

    pub(crate) fn load(&self) -> WriteRole {
        WriteRole::from_raw(self.0.load(Ordering::Acquire))
    }

    pub(crate) fn is_read_only(&self) -> bool {
        self.load() == WriteRole::ReadOnly
    }

    pub(crate) fn is_draining(&self) -> bool {
        self.load() == WriteRole::Draining
    }

    pub(crate) fn is_writer(&self) -> bool {
        self.load().is_writer()
    }

    fn transition(
        &self,
        step: fn(WriteRole) -> Result<WriteRole, WriteRole>,
    ) -> Result<(), WriteRole> {
        let current = self.load();
        let next = step(current)?;
        self.0
            .compare_exchange(
                current as u8,
                next as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map(|_| ())
            .map_err(WriteRole::from_raw)
    }

    pub(crate) fn try_promote(&self) -> Result<(), WriteRole> {
        self.transition(WriteRole::try_promote)
    }

    pub(crate) fn begin_drain(&self) -> Result<DrainGuard<'_>, WriteRole> {
        self.transition(WriteRole::try_begin_drain)?;
        Ok(DrainGuard { role: self })
    }

    fn complete_drain(&self) {
        self.transition(WriteRole::try_complete_drain)
            .expect("DrainGuard::complete requires WriteRole::Draining");
    }

    fn abort_drain(&self) {
        self.transition(WriteRole::try_abort_drain)
            .expect("DrainGuard::drop requires WriteRole::Draining");
    }
}

pub(crate) struct DrainGuard<'a> {
    role: &'a AtomicWriteRole,
}

impl DrainGuard<'_> {
    pub(crate) fn complete(self) {
        self.role.complete_drain();
        std::mem::forget(self);
    }
}

impl Drop for DrainGuard<'_> {
    fn drop(&mut self) {
        self.role.abort_drain();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promote_and_demote_complete_transitions() {
        let role = AtomicWriteRole::new(WriteRole::ReadOnly);
        assert!(role.is_read_only());
        assert!(!role.is_writer());
        assert!(!role.is_draining());
        assert_eq!(role.begin_drain().err(), Some(WriteRole::ReadOnly));

        role.try_promote().unwrap();
        assert_eq!(role.load(), WriteRole::Writable);
        assert!(role.is_writer());
        assert_eq!(role.try_promote(), Err(WriteRole::Writable));

        let guard = role.begin_drain().unwrap();
        assert_eq!(role.load(), WriteRole::Draining);
        assert!(role.is_draining());
        assert!(role.is_writer());
        assert!(!role.is_read_only());
        assert_eq!(role.try_promote(), Err(WriteRole::Draining));
        assert_eq!(role.begin_drain().err(), Some(WriteRole::Draining));

        guard.complete();
        assert_eq!(role.load(), WriteRole::ReadOnly);
        assert!(role.is_read_only());
        assert!(!role.is_draining());
    }

    #[test]
    fn drain_guard_drop_and_unwind_restore_writable() {
        let role = AtomicWriteRole::new(WriteRole::Writable);
        {
            let _guard = role.begin_drain().unwrap();
            assert_eq!(role.load(), WriteRole::Draining);
        }
        assert_eq!(role.load(), WriteRole::Writable);

        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = role.begin_drain().unwrap();
            assert_eq!(role.load(), WriteRole::Draining);
            std::panic::resume_unwind(Box::new("simulated demote unwind"));
        }));
        assert!(unwound.is_err());
        assert_eq!(role.load(), WriteRole::Writable);
        assert!(!role.is_draining());
    }
}
