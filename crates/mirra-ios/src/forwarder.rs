use crate::usbmuxd::UsbmuxdClient;
use mirra_core::Result;
use std::net::SocketAddr;
use tokio::io::copy_bidirectional;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{debug, warn};

/// Localhost TCP port forwarder that tunnels `127.0.0.1:<local_port>` -> iPhone `<device_port>` via `usbmuxd`.
pub struct UsbPortForwarder {
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
}

impl UsbPortForwarder {
    pub async fn start(
        usbmuxd: UsbmuxdClient,
        device_id: u32,
        device_port: u16,
        local_port: u16,
    ) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", local_port)).await?;
        let local_addr = listener.local_addr()?;
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((mut inbound, peer)) => {
                                let _ = inbound.set_nodelay(true);
                                let client = usbmuxd.clone();
                                let mut child_shutdown = shutdown_rx.clone();
                                tokio::spawn(async move {
                                    match client.connect_device_port(device_id, device_port).await {
                                        Ok(mut outbound) => {
                                            debug!("USB forward {peer} -> device {device_id}:{device_port}");
                                            tokio::select! {
                                                _ = copy_bidirectional(&mut inbound, &mut outbound) => {}
                                                _ = child_shutdown.changed() => {
                                                    debug!("USB forward {peer} cancelled by shutdown");
                                                }
                                            }
                                        }
                                        Err(e) => {
                                            warn!("USB forward failed for port {device_port}: {e}");
                                        }
                                    }
                                });
                            }
                            Err(e) => {
                                warn!("USB forwarder accept error: {e}");
                                break;
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            shutdown_tx,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for UsbPortForwarder {
    fn drop(&mut self) {
        self.stop();
    }
}
