//! Only the request that started a download may consume its waiters. The same
//! URL can be requested again by another account immediately after a cache clear.

use std::collections::HashMap;

pub(super) type ReadyCb = Box<dyn FnOnce(String) + Send + 'static>;

#[derive(Default)]
pub(super) struct Inflight {
    next: u64,
    entries: HashMap<String, (u64, Vec<ReadyCb>)>,
}

impl Inflight {
    pub(super) fn start(&mut self, key: String, callback: ReadyCb) -> u64 {
        debug_assert!(!self.contains_key(&key));
        self.next = self.next.wrapping_add(1);
        self.entries.insert(key, (self.next, vec![callback]));
        self.next
    }

    pub(super) fn current(&self, key: &str, ticket: u64) -> bool {
        self.entries.get(key).is_some_and(|(id, _)| *id == ticket)
    }

    pub(super) fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub(super) fn waiters(&mut self, key: &str) -> Option<&mut Vec<ReadyCb>> {
        self.entries.get_mut(key).map(|(_, waiters)| waiters)
    }

    pub(super) fn finish(&mut self, key: &str, ticket: u64) -> Option<Vec<ReadyCb>> {
        if !self.current(key, ticket) {
            return None;
        }
        self.entries.remove(key).map(|(_, waiters)| waiters)
    }

    pub(super) fn cancel(&mut self, key: &str) {
        self.entries.remove(key);
    }

    pub(super) fn clear(&mut self) {
        // Do not reset the counter. A decode may still be running on a worker.
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::Inflight;
    use std::sync::mpsc;

    #[test]
    fn clearing_the_cache_invalidates_old_work_even_when_the_key_is_reused() {
        let mut pending = Inflight::default();
        let key = "0:https://photo.example/p#orig";
        let first = pending.start(key.into(), Box::new(|_| panic!("old account")));
        pending.clear();
        assert!(pending.finish(key, first).is_none());

        let (tx, rx) = mpsc::channel();
        let second = pending.start(key.into(), Box::new(move |s| tx.send(s).unwrap()));
        assert!(!pending.current(key, first));
        assert!(pending.finish(key, first).is_none());
        assert!(pending.current(key, second));
        for ready in pending.finish(key, second).unwrap() {
            ready("new account".into());
        }
        assert_eq!(rx.try_recv().unwrap(), "new account");
        assert!(pending.finish(key, second).is_none());
    }

    #[test]
    fn only_the_active_request_can_publish_even_when_it_has_multiple_waiters() {
        let mut pending = Inflight::default();
        let first = pending.start("a".into(), Box::new(|_| {}));
        let other = pending.start("b".into(), Box::new(|_| {}));
        pending.cancel("a");
        let replacement = pending.start("a".into(), Box::new(|_| {}));
        pending.waiters("a").unwrap().push(Box::new(|_| {}));
        assert!(pending.finish("a", first).is_none());
        assert!(pending.finish("a", other).is_none());
        assert_eq!(pending.finish("a", replacement).unwrap().len(), 2);
        assert_eq!(pending.finish("b", other).unwrap().len(), 1);
    }
}
