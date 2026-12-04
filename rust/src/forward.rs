//! State for SSH local forwards. The caller serializes access with the session lock.
use crate::transport::Job;
use anyhow::{Context, Result};
use std::{collections::BTreeMap, num::NonZeroU16};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Target {
    ipv6: bool,
    port: NonZeroU16,
}
impl Target {
    pub fn new(host: &str, port: u16) -> Option<Self> {
        let ipv6 = match host.to_ascii_lowercase().as_str() {
            "localhost" | "127.0.0.1" | "0.0.0.0" => false,
            "[::1]" | "[::]" => true,
            _ => return None,
        };
        Some(Self {
            ipv6,
            port: NonZeroU16::new(port)?,
        })
    }
    pub fn label(self) -> String {
        format!(
            "{}:{}",
            if self.ipv6 { "[::1]" } else { "127.0.0.1" },
            self.port
        )
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forward {
    pub target: Target,
    pub local_port: u16,
    // A lost mux reply may leave a listener behind. Keep it visible for cleanup.
    pub active: bool,
}
impl Forward {
    pub fn specification(&self) -> String {
        format!("127.0.0.1:{}:{}", self.local_port, self.target.label())
    }
}
pub(crate) trait Control {
    fn allocate(&self) -> Result<u16>;
    fn forward(&self, entry: &Forward, enable: bool, job: &Job) -> Result<()>;
}
#[derive(Default)]
pub(crate) struct Forwardings(BTreeMap<Target, Forward>);
impl Forwardings {
    pub fn list(&self) -> Vec<Forward> {
        self.0.values().cloned().collect()
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn open(&mut self, control: &impl Control, target: Target, job: &Job) -> Result<Forward> {
        job.check()?;
        if let Some(entry) = self.0.get(&target) {
            if entry.active {
                return Ok(entry.clone());
            }
            self.stop(control, target, job)
                .context("A previous forward still needs cleanup")?;
        }
        // The socket reservation must be released before OpenSSH can bind it.
        // Retry on a lost race; every failed attempt is explicitly cancelled.
        for attempt in 0..3 {
            job.check()?;
            let mut entry = Forward {
                target,
                local_port: control.allocate()?,
                active: false,
            };
            self.0.insert(target, entry.clone());
            let result = control.forward(&entry, true, job).and_then(|_| job.check());
            match result {
                Ok(()) => {
                    entry.active = true;
                    self.0.insert(target, entry.clone());
                    return Ok(entry);
                }
                Err(error) => {
                    // Cancellation of the request must not cancel its cleanup too.
                    if let Err(cleanup) = control.forward(&entry, false, &Job::default()) {
                        return Err(error.context(format!("Forward setup failed; cleanup is pending ({cleanup:#}). Use Stop or close the workspace")));
                    }
                    self.0.remove(&target);
                    job.check()?;
                    if attempt == 2 {
                        return Err(error);
                    }
                }
            }
        }
        unreachable!()
    }
    pub fn stop(&mut self, control: &impl Control, target: Target, job: &Job) -> Result<()> {
        if let Some(entry) = self.0.get_mut(&target) {
            entry.active = false;
            control.forward(entry, false, job)?;
            self.0.remove(&target);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    #[derive(Default)]
    struct Mock {
        allocated: Cell<u16>,
        events: RefCell<Vec<(u16, bool)>>,
        listeners: RefCell<Vec<u16>>,
        fail_open: Cell<bool>,
        fail_stop: Cell<bool>,
        cancel_open: Cell<bool>,
    }
    impl Control for Mock {
        fn allocate(&self) -> Result<u16> {
            self.allocated.set(self.allocated.get() + 1);
            Ok(18000 + self.allocated.get())
        }
        fn forward(&self, entry: &Forward, enable: bool, job: &Job) -> Result<()> {
            job.check()?;
            self.events.borrow_mut().push((entry.local_port, enable));
            if enable {
                self.listeners.borrow_mut().push(entry.local_port);
                if self.cancel_open.get() {
                    job.cancel();
                }
                // Simulate a reply lost after the master applied the request.
                anyhow::ensure!(!self.fail_open.get(), "Lost mux reply");
            } else {
                anyhow::ensure!(!self.fail_stop.get(), "Master not responding");
                self.listeners
                    .borrow_mut()
                    .retain(|p| *p != entry.local_port);
            }
            Ok(())
        }
    }
    fn target() -> Target {
        Target::new("localhost", 8080).unwrap()
    }
    #[test]
    fn reuse_stop_and_reopen_use_one_listener_per_target() -> Result<()> {
        let control = Mock::default();
        let mut forwards = Forwardings::default();
        let job = Job::default();
        let first = forwards.open(&control, target(), &job)?;
        assert_eq!(first, forwards.open(&control, target(), &job)?);
        assert_eq!(*control.listeners.borrow(), vec![first.local_port]);
        forwards.stop(&control, target(), &job)?;
        assert!(control.listeners.borrow().is_empty());
        assert!(forwards.list().is_empty());
        assert_ne!(
            first.local_port,
            forwards.open(&control, target(), &job)?.local_port
        );
        Ok(())
    }
    #[test]
    fn ipv4_and_ipv6_endpoints_remain_distinct() -> Result<()> {
        let control = Mock::default();
        let mut forwards = Forwardings::default();
        let job = Job::default();
        let v4 = forwards.open(&control, target(), &job)?;
        let v6 = forwards.open(&control, Target::new("[::1]", 8080).unwrap(), &job)?;
        assert_ne!(v4.local_port, v6.local_port);
        assert_eq!(v6.specification(), "127.0.0.1:18002:[::1]:8080");
        assert_eq!(forwards.list().len(), 2);
        Ok(())
    }
    #[test]
    fn lost_replies_are_cleaned_up_before_bounded_retries() {
        let control = Mock::default();
        control.fail_open.set(true);
        let mut forwards = Forwardings::default();
        assert!(forwards.open(&control, target(), &Job::default()).is_err());
        assert_eq!(control.allocated.get(), 3);
        assert_eq!(
            *control.events.borrow(),
            vec![
                (18001, true),
                (18001, false),
                (18002, true),
                (18002, false),
                (18003, true),
                (18003, false)
            ]
        );
        assert!(control.listeners.borrow().is_empty());
        assert!(forwards.list().is_empty());
    }
    #[test]
    fn cancellation_after_setup_cleans_up_with_a_fresh_job() {
        let control = Mock::default();
        control.cancel_open.set(true);
        let mut forwards = Forwardings::default();
        assert!(forwards.open(&control, target(), &Job::default()).is_err());
        assert_eq!(control.allocated.get(), 1);
        assert!(control.listeners.borrow().is_empty());
        assert!(forwards.list().is_empty());
        let job = Job::default();
        job.cancel();
        assert!(forwards.open(&control, target(), &job).is_err());
        assert_eq!(control.allocated.get(), 1);
    }
    #[test]
    fn failed_cleanup_stays_visible_and_cannot_be_reused() -> Result<()> {
        let control = Mock::default();
        control.fail_open.set(true);
        control.fail_stop.set(true);
        let mut forwards = Forwardings::default();
        assert!(forwards.open(&control, target(), &Job::default()).is_err());
        assert_eq!(forwards.list().len(), 1);
        assert!(!forwards.list()[0].active);
        assert!(forwards.open(&control, target(), &Job::default()).is_err());
        assert_eq!(control.allocated.get(), 1);
        control.fail_stop.set(false);
        forwards.stop(&control, target(), &Job::default())?;
        assert!(forwards.list().is_empty());
        assert!(control.listeners.borrow().is_empty());
        Ok(())
    }
    #[test]
    fn stopping_failure_does_not_report_success() -> Result<()> {
        let control = Mock::default();
        let mut forwards = Forwardings::default();
        forwards.open(&control, target(), &Job::default())?;
        control.fail_stop.set(true);
        assert!(forwards.stop(&control, target(), &Job::default()).is_err());
        assert!(!forwards.list()[0].active);
        control.fail_stop.set(false);
        forwards.stop(&control, target(), &Job::default())?;
        assert!(forwards.list().is_empty());
        Ok(())
    }
}
