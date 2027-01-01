//! Is there internet? Windows already knows, so ask it; nothing is sent to any server.
use std::{sync::atomic::{AtomicBool, Ordering::Relaxed}, time::Duration};
use windows::Win32::{Networking::NetworkListManager::{INetworkListManager, NetworkListManager}, System::Com::*};

static OFFLINE: AtomicBool = AtomicBool::new(false);
const HOLD: u32 = 3; // checks in a row, two seconds apart

pub fn offline() -> bool { OFFLINE.load(Relaxed) }
#[cfg(test)]
pub fn pretend(offline: bool) { OFFLINE.store(offline, Relaxed); }

/// Change the answer only once `now` has differed for HOLD checks in a row.
fn settle(shown: bool, now: bool, run: &mut u32) -> bool {
    *run = if now == shown { 0 } else { *run + 1 };
    if *run >= HOLD { *run = 0; now } else { shown }
}

/// Virtual adapters (VPN, VirtualBox) stay connected without internet, so ask about the internet, not the link.
/// No answer counts as online: a false alarm is worse than a late one.
fn is_offline(list: &Option<INetworkListManager>) -> bool {
    list.as_ref().and_then(|l| unsafe { l.IsConnectedToInternet() }.ok()).is_some_and(|on| !on.as_bool())
}

pub fn watch() {
    std::thread::spawn(|| {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        let mut run = 0;
        loop {
            let list = unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL) }.ok(); // afresh, in case its service restarted
            OFFLINE.store(settle(offline(), is_offline(&list), &mut run), Relaxed);
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_dropouts_are_ignored() {
        let (mut shown, mut run, mut seen) = (false, 0, String::new());
        for now in "..xx.xxxxx..x...".chars() {
            shown = settle(shown, now == 'x', &mut run);
            seen.push(if shown { 'x' } else { '.' });
        }
        assert_eq!(seen, ".......xxxxxxxx.");
    }
    /// Read-only: cargo test this_machine -- --ignored --nocapture
    #[test]
    #[ignore]
    fn this_machine() {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        let t = std::time::Instant::now();
        let n = 50;
        let mut off = false;
        for _ in 0..n { off = is_offline(&unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL) }.ok()); }
        println!("offline: {off}, {:?} per check", t.elapsed() / n);
    }
}
