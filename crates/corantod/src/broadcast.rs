use coranto_core::WsServerEvent;
use tokio::sync::broadcast;

const DEFAULT_BUS_CAPACITY: usize = 256;

/// Lightweight in-process broadcast bus pushing typed daemon events to all
/// authenticated WebSocket clients.
#[derive(Debug, Clone)]
pub struct EventBus {
    tx: broadcast::Sender<WsServerEvent>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(DEFAULT_BUS_CAPACITY);
        Self { tx }
    }

    /// Publishes an event; safely ignored when no WebSocket clients are subscribed.
    pub fn publish(&self, event: WsServerEvent) {
        let _ = self.tx.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WsServerEvent> {
        self.tx.subscribe()
    }
}
