//! Publicador común de los hilos de estado.
//!
//! Los lectores D-Bus despiertan en ráfagas (un reescaneo de WiFi, beacons de
//! Bluetooth) y leen más rápido de lo que la UI dibuja. `Publisher` deja **un
//! solo** `invoke_from_event_loop` en vuelo por fuente: mientras hay uno
//! encolado los avisos nuevos solo reemplazan el estado pendiente, así la UI
//! nunca dibuja pasos intermedios que nadie llegó a ver y el event loop no se
//! llena de closures.

use std::sync::{Arc, Mutex};

struct Slot<T> {
    latest: Option<T>,
    scheduled: bool,
}

struct Inner<T> {
    slot: Mutex<Slot<T>>,
    // Solo se ejecuta desde el hilo de UI, pero `Inner` viaja en un `Arc`
    // entre hilos: el `Mutex` es lo que hace falta para que sea `Sync`.
    apply: Mutex<Box<dyn Fn(T) + Send>>,
}

/// Clonable: cada hilo tiene su copia y publica sin coordinarse con nadie.
pub struct Publisher<T> {
    inner: Arc<Inner<T>>,
}

impl<T> Clone for Publisher<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T: Send + 'static> Publisher<T> {
    /// `apply` corre en el hilo de UI: ahí viven el `upgrade()` del `Weak` y
    /// la escritura de globals.
    pub fn new(apply: impl Fn(T) + Send + 'static) -> Self {
        Self {
            inner: Arc::new(Inner {
                slot: Mutex::new(Slot {
                    latest: None,
                    scheduled: false,
                }),
                apply: Mutex::new(Box::new(apply)),
            }),
        }
    }

    /// Publica desde cualquier hilo. Si ya hay un aviso encolado, este
    /// reemplaza al pendiente (no se pierde: se aplica el más nuevo).
    pub fn publish(&self, value: T) {
        let mut slot = self.inner.slot.lock().unwrap();
        slot.latest = Some(value);
        if slot.scheduled {
            return;
        }
        slot.scheduled = true;
        drop(slot);

        let inner = self.inner.clone();
        let _ = slint::invoke_from_event_loop(move || inner.flush());
    }
}

impl<T: Send + 'static> Inner<T> {
    /// Una pasada por cada estado recibido mientras se aplicaba el anterior.
    fn flush(&self) {
        loop {
            let value = self.slot.lock().unwrap().latest.take();
            let Some(value) = value else {
                // Nada pendiente: suelta el turno. Si un hilo publicó entre
                // el `take` y esto, su estado sigue en el slot.
                let mut slot = self.slot.lock().unwrap();
                if slot.latest.is_none() {
                    slot.scheduled = false;
                    return;
                }
                drop(slot);
                continue;
            };
            (self.apply.lock().unwrap())(value);
        }
    }
}
