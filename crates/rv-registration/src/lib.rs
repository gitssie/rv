//! Host adapter only. Python's StateChart remains the workflow authority.
pub mod environment;
pub mod import;
mod process;
pub mod runner;
#[cfg(windows)]
mod windows_job;
use rv_core::ConnectionId;
use std::{
    collections::HashSet,
    sync::{Mutex, OnceLock},
};
fn devices() -> &'static Mutex<HashSet<ConnectionId>> {
    static DEVICES: OnceLock<Mutex<HashSet<ConnectionId>>> = OnceLock::new();
    DEVICES.get_or_init(Default::default)
}
pub fn device_busy(id: ConnectionId) -> bool {
    devices()
        .lock()
        .map(|set| set.contains(&id))
        .unwrap_or(true)
}
pub struct DeviceReservation(ConnectionId);
impl DeviceReservation {
    pub fn acquire(id: ConnectionId) -> Result<Self, String> {
        if !devices().lock().map_err(|_| "设备占用锁不可用")?.insert(id) {
            return Err("此手机正在执行注册".into());
        }
        Ok(Self(id))
    }
}
impl Drop for DeviceReservation {
    fn drop(&mut self) {
        if let Ok(mut set) = devices().lock() {
            set.remove(&self.0);
        }
    }
}
