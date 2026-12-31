use rutis::host::ErrorKind;
use rutis::{Ctx, Error};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

pub struct Registration<T> {
    pub name: String,
    pub value: T,
    id: u64,
}

struct State<T> {
    next: u64,
    entries: BTreeMap<String, Arc<Registration<T>>>,
}

pub struct Registrations<T> {
    state: Mutex<State<T>>,
    version: watch::Sender<u64>,
}

impl<T> Default for Registrations<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                next: 0,
                entries: BTreeMap::new(),
            }),
            version: watch::channel(0).0,
        }
    }
}

impl<T: Send + Sync + 'static> Registrations<T> {
    pub fn register(
        self: &Arc<Self>,
        ctx: &Ctx,
        name: impl Into<String>,
        value: T,
    ) -> Result<Arc<Registration<T>>, Error> {
        let name = name.into();
        let registration = {
            let mut state = self.state.lock().unwrap();
            if state.entries.contains_key(&name) {
                return Err(rutis::Error::from(ErrorKind::PluginFailed(
                    format!("{name} is registered already").into(),
                )));
            }
            state.next += 1;
            let registration = Arc::new(Registration {
                name: name.clone(),
                value,
                id: state.next,
            });
            state.entries.insert(name, registration.clone());
            registration
        };
        let table = Arc::downgrade(self);
        let (name, id) = (registration.name.clone(), registration.id);
        let registered = ctx.effect(move || async move {
            if let Some(table) = table.upgrade() {
                table.withdraw(&name, id);
            }
            Ok(())
        });
        match registered {
            Ok(_) => {
                self.version.send_modify(|version| *version += 1);
                Ok(registration)
            }
            Err(error) => {
                self.withdraw(&registration.name, registration.id);
                Err(error)
            }
        }
    }

    fn withdraw(&self, name: &str, id: u64) {
        let removed = {
            let mut state = self.state.lock().unwrap();
            match state.entries.get(name) {
                Some(entry) if entry.id == id => state.entries.remove(name),
                _ => None,
            }
        };
        if removed.is_some() {
            self.version.send_modify(|version| *version += 1);
        }
    }

    pub fn get(&self, name: &str) -> Option<Arc<Registration<T>>> {
        self.state.lock().unwrap().entries.get(name).cloned()
    }

    pub fn all(&self) -> Vec<Arc<Registration<T>>> {
        self.state
            .lock()
            .unwrap()
            .entries
            .values()
            .cloned()
            .collect()
    }

    pub fn changes(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }
}
