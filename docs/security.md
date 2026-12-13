# Stealth Mode and Web KVM Security

[Kali Cyberdeck Edition](../README.md) / [Docs](README.md) / Stealth Mode and Web KVM Security

Because a cyberdeck is often plugged into unknown or hostile Wi-Fi and Ethernet networks, you can lock down incoming access in seconds:

- **Turn on Stealth Mode**:
  - **On the screen**: open `Menu -> Network -> Stealth mode` (or `Settings -> Stealth mode`) and switch it to **`ON`**. The home screen will show **`[STEALTH]`** at the top.
  - **In a terminal**: run `sudo cz-stealth on` (use `sudo cz-stealth off` to turn it off, or `cz-stealth status` to check).
- **What Stealth Mode does**:
  - **Blocks incoming connections on Wi-Fi, Ethernet, and modem links** (`wlan*`, `lan0`, USB adapters, `ppp*`, and `wwan*`): other people on the network cannot scan your open ports, connect to SSH, or ping your device.
  - **Keeps your own tools working**: all outgoing scans, web requests, and recon tools still work normally, and your USB-C cable (`10.55.0.1`) stays open so you never lock yourself out.
  - **Keeps sharing working**: while [Net Sharing](sharing.md) is on, the shared port still gives its devices addresses (DHCP), names (DNS), and ping. All other incoming connections on that port stay blocked, with or without Stealth Mode.
  - **Hides your identity**: uses a new random MAC address each time you join a Wi-Fi or Ethernet network, randomizes Wi-Fi scan probes, and never sends the `kali-cardputerzero` device name to DHCP routers.
  - **Turns off LAN Web KVM**: if Web KVM was set to `LAN`, Stealth Mode shuts it off automatically until Stealth Mode is turned back off (`USB` Web KVM over the cable still works).
- **Using Web KVM (`:8899`) safely**:
  - Web KVM is **off by default** so nothing listens on port `8899` until you ask for it.
  - Open **Web KVM** from **Network** or **Settings**. On **Mode**, press Left/Right to pick **`USB`** (reachable only over `10.55.0.1` USB-C and `127.0.0.1`) or **`LAN`** (reachable on Wi-Fi/Ethernet when Stealth Mode is off).
  - Enter the **PIN** shown below **Mode** in [Web KVM](web-kvm.md). Plain HTTP leaves the PIN and session unencrypted. Use [HTTPS](web-kvm.md#https-and-sudo) on shared networks and for remote sudo prompts.
  - Set **Mode** to **OFF** when you are done, and port `8899` closes right away. `Log out` in the top bar ends the login in one browser only.
- **Choosing the PIN** in **Web KVM**:
  - **`PIN`** shows the current PIN. Press **OK**, enter 6 to 12 digits, then press **Enter** to save. This sets **New PIN** to **Never**.
  - **`New PIN`**: **`Each time on`** (the default) makes a new 6-digit PIN each time you turn the Web KVM on from `OFF`. A PIN that somebody saw earlier then stops working. **`Never`** keeps the same PIN.
  - **`Regenerate PIN`** immediately replaces the current PIN with a random 6-digit PIN.
  - When the PIN changes, every browser must log in again.
- **Wrong PINs**:
  - The Web KVM answers a wrong PIN after 1 second, and all other logins wait during that second. Guesses sent at the same time thus do not go faster.
  - After 10 wrong PINs in a row, the Web KVM refuses all logins for 5 minutes, also with the right PIN. The login page shows how long to wait.
- **The `Desktop` page**: the Web KVM opens the Kali desktop over its own PIN-protected connection. For this, the desktop VNC server (`wayvnc`) listens only on `127.0.0.1`, so no new port opens on the network. Your `Remote VNC (:5900)` setting does not change, and the desktop stops 30 seconds after the last `Desktop` tab closes.
