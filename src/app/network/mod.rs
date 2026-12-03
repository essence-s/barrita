//! Estado de red de la barra: lee `services::network` en un hilo propio y
//! publica solo cuando cambió el bearer o el internet real.

use crate::services::network::{self, NetworkInfo};
use crate::services::publisher::Publisher;
use dbus::blocking::Connection;
use slint::ComponentHandle;
use std::thread;
use std::time::Duration;

const RECONNECT_DELAY: Duration = Duration::from_secs(10);
/// Relectura periódica: cubre el resultado del check de conectividad y los
/// reinicios de NM que no dejan señal.
const RESYNC_INTERVAL: Duration = Duration::from_secs(30);

pub struct NetworkController;

impl NetworkController {
    pub fn connect(window: &crate::StatusBarWindow) {
        window
            .global::<crate::NetworkAdapter>()
            .on_network_clicked(|| {
                log::info!("[network] clicked");
            });

        let weak = window.as_weak();
        let publisher = Publisher::new(move |info: NetworkInfo| {
            if let Some(window) = weak.upgrade() {
                let adapter = window.global::<crate::NetworkAdapter>();
                adapter.set_connected(info.connected);
                adapter.set_connection_type(info.kind.as_str().into());
                adapter.set_current_status(info.kind.as_str().into());
            }
        });

        // Estado pesimista hasta la primera lectura D-Bus.
        publisher.publish(NetworkInfo::UNKNOWN);

        thread::spawn(move || {
            loop {
                let conn = match Connection::new_system() {
                    Ok(c) => c,
                    Err(e) => {
                        log::warn!(
                            "[network] cannot connect to D-Bus system bus: {e} — retry in 10s"
                        );
                        thread::sleep(RECONNECT_DELAY);
                        continue;
                    }
                };

                if let Err(e) = conn.add_match_no_cb(&format!(
                    "type='signal',interface='org.freedesktop.DBus.Properties',\
                     member='PropertiesChanged',path='{}'",
                    network::NM_PATH
                )) {
                    log::error!("[network] failed to add D-Bus match rule: {e} — retry in 10s");
                    thread::sleep(RECONNECT_DELAY);
                    continue;
                }

                // Fuerza un connectivity check fresco al arrancar (best effort).
                {
                    let proxy = conn.with_proxy(
                        network::NM_SERVICE,
                        network::NM_PATH,
                        network::DBUS_TIMEOUT,
                    );
                    let _: Result<(u32,), dbus::Error> =
                        proxy.method_call(network::NM_IFACE, "CheckConnectivity", ());
                }

                let mut last = network::read(&conn);
                log::info!(
                    "[network] initial — connected={} kind={:?}",
                    last.connected,
                    last.kind
                );
                publisher.publish(last);

                // Bucle de eventos: señales + relectura periódica.
                loop {
                    match conn.channel().read_write(Some(RESYNC_INTERVAL)) {
                        Ok(_) => {}
                        Err(_) => {
                            log::warn!("[network] D-Bus disconnected — reconnecting");
                            break;
                        }
                    }
                    while conn.channel().pop_message().is_some() {}

                    let current = network::read(&conn);
                    if current != last {
                        if current.connected != last.connected {
                            log::info!(
                                "[network] {} (kind {:?} → {:?})",
                                if current.connected {
                                    "connected — internet available"
                                } else {
                                    "disconnected — no internet"
                                },
                                last.kind,
                                current.kind
                            );
                        } else {
                            log::info!(
                                "[network] bearer changed ({:?} → {:?})",
                                last.kind,
                                current.kind
                            );
                        }
                        last = current;
                        publisher.publish(last);
                    }
                }

                thread::sleep(RECONNECT_DELAY);
            }
        });
    }
}
