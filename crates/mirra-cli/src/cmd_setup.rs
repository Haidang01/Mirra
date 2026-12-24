use anyhow::Result;
use mirra_core::{ConnectionType, MirraConfig};
use mirra_ios::{
    discover_all_devices, discover_wireless_coredevices, forget_wireless_pairing, mount_ddi_auto,
    pair_wireless_over_usb, wireless_store_dir, UsbmuxdClient,
};
use std::time::Duration;

pub(crate) fn run_devices(
    rt: &tokio::runtime::Runtime,
    config: &MirraConfig,
    json: bool,
) -> Result<()> {
    let devices = rt.block_on(discover_all_devices(
        &config.usbmuxd_addr,
        Duration::from_millis(600),
    ));
    if json {
        println!("{}", serde_json::to_string_pretty(&devices)?);
    } else if devices.is_empty() {
        println!("No iOS devices found via USB (usbmuxd) or Wi-Fi (mDNS).");
        println!("Tip: Run `mirra doctor` to automatically diagnose USB/AMDS/Wi-Fi issues, or `mirra demo` to test the GPU mirror window.");
    } else {
        println!(
            "{:<22} {:<26} {:<8} {:<16} {:<12}",
            "NAME", "UDID", "LINK", "ADDRESS", "STATE"
        );
        println!("{}", "-".repeat(88));
        for d in devices {
            println!(
                "{:<22} {:<26} {:<8} {:<16} {:<12}",
                d.name,
                d.short_udid(),
                d.connection.to_string(),
                d.ip_address.unwrap_or_else(|| "127.0.0.1 (USB)".into()),
                d.state.to_string()
            );
        }
    }
    Ok(())
}

pub(crate) fn run_ddi_mount(rt: &tokio::runtime::Runtime, config: &MirraConfig) -> Result<()> {
    let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
    let devs = rt.block_on(mux.list_devices())?;
    let usb_dev = devs
        .into_iter()
        .find(|d| d.connection_type == ConnectionType::Usb)
        .ok_or_else(|| {
            anyhow::anyhow!("No USB iPhone detected via usbmuxd. Connect via USB cable first.")
        })?;

    println!("Mounting Developer Disk Image for UDID {}...", usb_dev.udid);
    let outcome = rt.block_on(mount_ddi_auto(
        &config.usbmuxd_addr,
        &usb_dev.udid,
        usb_dev.device_id,
    ))?;
    println!(
        "DDI Mount Success! method={} | already_mounted={} | cache={}",
        outcome.method,
        outcome.already_mounted,
        outcome.cache_dir.display()
    );
    Ok(())
}

pub(crate) fn run_wifi_pair(rt: &tokio::runtime::Runtime, config: &MirraConfig) -> Result<()> {
    let mux = UsbmuxdClient::new(&config.usbmuxd_addr);
    let devs = rt.block_on(mux.list_devices())?;
    let usb_dev = devs
        .into_iter()
        .find(|d| d.connection_type == ConnectionType::Usb)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "No USB iPhone detected via usbmuxd. Plug in the USB cable once to run `mirra wifi-pair`."
            )
        })?;

    println!(
        "Starting one-time Wireless RemotePairing over USB (UDID {})...",
        usb_dev.udid
    );
    println!("-> Unlock your iPhone screen; if prompted to Allow/Trust, tap Allow.");
    let meta = rt.block_on(pair_wireless_over_usb(
        &config.usbmuxd_addr,
        &usb_dev.udid,
        usb_dev.device_id,
    ))?;
    println!();
    println!("Wireless Zero-WDA Pairing Ready!");
    println!(
        "  Device      : {} ({}, iOS {})",
        meta.device_name, meta.model, meta.ios_version
    );
    println!("  Host ID     : {}", meta.host_name);
    println!("  Key Storage : {}", wireless_store_dir().display());
    println!("Scanning Wi-Fi LAN for `_remotepairing._tcp`...");
    let found = rt.block_on(discover_wireless_coredevices(Duration::from_secs(2)));
    if let Some(w) = found.iter().find(|d| {
        d.matched_meta
            .as_ref()
            .map(|m| m.udid == meta.udid)
            .unwrap_or(false)
    }) {
        println!(
            "  Wi-Fi Status: ONLINE at {}:{} (cryptographic authTag verified!)",
            w.ip, w.port
        );
    } else {
        println!(
            "  Wi-Fi Status: Found {} `_remotepairing._tcp` endpoint(s) on LAN (make sure PC & iPhone are on the same Wi-Fi).",
            found.len()
        );
    }
    println!();
    println!("You can now unplug the USB cable and run:");
    println!("  mirra connect --wifi");
    Ok(())
}

pub(crate) fn run_wifi_forget(udid: &str) -> Result<()> {
    if forget_wireless_pairing(&udid)? {
        println!("Removed saved wireless pairing record for UDID {udid}.");
    } else {
        println!("No saved wireless pairing record found for UDID {udid}.");
    }
    Ok(())
}
