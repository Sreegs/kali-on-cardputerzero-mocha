# Security: Device Lock, Stealth Mode and Web KVM

[Kali Cyberdeck Edition](../README.md) / [Docs](README.md) / Security: Device Lock, Stealth Mode and Web KVM

This page has two parts:

- [Stealth Mode and Web KVM](#stealth-mode-and-web-kvm): what other people on the network can reach, and how the Web KVM PIN protects the Web KVM.
- [Lock the Device](#lock-the-device): what a person who holds the device can do, and the status of the login password, `sudo`, SSH, Web KVM, and USB.

## Stealth Mode and Web KVM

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

## Lock the Device

Open `Settings -> Security`. The first four rows set the lock. The other rows show what the device leaves open to other people.

- **To lock the device**: select **`Lock Now`**, or hold **`Tab`** for `1.2s`. The lock screen shows `Device Locked`, `Press TAB or ENTER`, `to unlock`. Then the panel goes dark.
- **`Unlock With`**: press **OK** to open the list. Select an option, then press **OK** again.
  - **`TAB or ENTER`** (the default): **`Tab`**, **`Enter`**, or the **`Unlock`** soft key unlocks the device. This option stops key presses by accident, for example in a bag. It does not stop a person.
  - **`Password`**: the same keys open a field for your login password. Before the option changes, the device asks for the password one time. The option changes only after the correct password.
- **When the device is locked with `Password`**:
  - Any key on the device shows the lock screen for 4 seconds. The lock screen hides the status bar, the menus, and the apps behind it.
  - **`Tab`** or **`Enter`** opens the password field. **`Esc`** erases the text and goes back to the lock screen. After 30 seconds with no key, the panel goes dark again.
  - After a wrong password, the text stays in the field. You can correct one wrong character and press **`Enter`** again. While the device examines the password, `Enter` does not work.
  - After 5 wrong passwords in a row, the next password must wait 30 seconds. Each wrong password after that doubles the wait, to a maximum of 30 minutes. The field shows the time that is left. A reboot does not reset the count.
  - Apps that take the panel or the keyboard for themselves do not start until you unlock. These include `Terminal (Zsh)`, `M5 Launcher`, and `Input (Kbd + Mouse)` in `Kali Desktop`.
  - The [Web KVM](web-kvm.md) continues to work, because it has its own PIN. It shows the shell, not the lock screen. While the lock screen or the password field is on the panel, the Web KVM waits. If you do not want Web KVM access, set its **Mode** to **`OFF`** before you lock.
- **`Auto-Lock`**: press Left/Right to select **`OFF`**, **`1m`**, **`5m`**, **`15m`**, or **`30m`**. If no key on the device is pressed for this time, the device locks.
- **`Lock at Boot`**: if this is **`ON`**, the device is locked each time the shell starts. It uses the **`Unlock With`** option.
- **The status rows** show the current state. They do not change it:
  - **`Login Password`**: **`Default`** while the password is still `kali`, and **`Changed`** after you change it.
  - **`sudo`**: **`No password`** or **`Asks password`**.
  - **`SSH`**: **`OFF`**, **`Password login`**, or **`Keys only`**.
  - **`Web KVM`**: **`OFF`**, or the mode and the protocol with **`+ PIN`**, for example `USB / HTTPS + PIN`.
  - **`USB Gadget`**: **`OFF`**, or the USB functions that are on, for example `MTP + serial`.

> [!CAUTION]
> If **`Login Password`** shows **`Default`**, run `passwd` in a terminal before you use **`Password`**. All people can find the default password `kali`.
