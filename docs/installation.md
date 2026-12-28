# Installation and requirements

Install CX as your ordinary user on Linux x86_64 or ARM64. No Rust toolchain is needed for released binaries.

## Install and update safely

```sh
curl -fsSL https://raw.githubusercontent.com/1unarzDev/cx/main/install.sh | sh
cx
cx add user@host                 # existing SSH alias also works
cx add robot@192.168.0.2 --via laptop
cx add --one-way robot@host      # it never gets a key to your machines
```

Install as your ordinary user. Missing dependencies require an explicit package-manager confirmation through your terminal; no Rust toolchain is needed. The installer verifies downloads using the pinned [release public key](../release-key.pem), stages privately and replaces the binary atomically. Re-running is safe; failed/offline downloads preserve an existing installation. After updating with the installer, reopen an already-running viewer to use the new binary; sessions keep running. The script itself is trusted from GitHub over HTTPS. Builds also carry GitHub provenance.

## Dependencies and platform support

**Requirements:** Linux; guarded filesystem mutations need kernel 5.6+ and fail safely when unavailable. The installer offers OpenSSH, tmux, curl, OpenSSL, Poppler (PDF previews), iproute2, ping and ncurses/terminfo utilities through apt, dnf/yum or pacman. Image decoding, Markdown and tar/tar.gz previews are bundled; no Yazi or graphics protocol is required. NetworkManager and AI runtimes are optional and are not installed by cx. Transfers use supported detached processes; a working systemd user manager is needed when launched from a service cgroup. Fish, Bash and Zsh work; terminal colors/backgrounds remain yours. Agents and their credentials stay on the execution host. Enrollment checks platform compatibility and required utilities before replacing the helper, and supplies signed portable tmux when it is absent. The installer can supply the broader set of optional preview and networking utilities on a fresh execution host. Cross-architecture enrollment downloads the matching signed release on the viewer, then transfers it over SSH; the robot need not have internet access. Minimal host utilities must already be available on that execution host; see [robot execution and updates](robot-tools.md) for portable tmux enrollment.

## Adding a device

`cx add` puts the cx binary in `~/.local/bin` of an ordinary account on the device, and a portable tmux when it has none. It needs SSH access that already works (`ssh user@host`).

- **Directories.** cx installs only where no other user of the device can change files. On Ubuntu, `~/.local` is often group-writable; cx removes that permission from `~/.local`, `~/.local/bin`, `~/.local/state` and `~/.local/state/cx` when they are yours, and says so. It refuses, with the path and how to fix it, when one of them is a symbolic link or belongs to someone else, or when your home directory or a directory above it is writable by others.
- **Which way keys go.** By default the device becomes a core device: cx sets up keys so that it and your other core devices can log in to each other. `cx add --one-way user@host` gives the device no key to this one or your others, from the start; use it for robots and shared machines. Adding a one-way device again keeps it one-way (`cx device promote NAME` changes that). `--one-way` on a device that was core also takes back the keys cx installed for it on this device and on the core devices it can reach, and names the devices where you should demote it too. SSH keys you put there yourself are not touched. In cx, Tab in the **Add by SSH address** prompt makes the same choice.
- **Adding a device again.** At the address it had, it keeps its entry, also after a reinstall with the same host name and account. At another address it keeps the entry when the SSH host keys in your `known_hosts` for the two addresses are the same device's; `cx add` then names both. When they are not, or your SSH config turns host key checking off, the old entry stays as it is. A device with the same machine id is then not added: if it is that device, remove the old entry first (`cx device remove NAME`). One that only has the same host name and account is added as another device, with a number in its name (`NAME-2`), and `cx add` says where the first one is. If an entry moved because a robot passed your login on to that device, `cx device edit NAME OLD-ADDRESS` puts it back. `--one-way` never changes a core device that is met at a new address, because a robot can pass your login on to one: add it there without `--one-way` first. Two devices can't have the same address.
- **What is still open.** After adding a core device, cx names each pair of devices it could not connect yet and why. An open cx retries every minute, and `cx device sync` at once; it answers `"state":"busy"` while another cx process is doing it.

## Minimal robot enrollment

Robot enrollment can use `cx add user@host --via enrolled-device --minimal` on an immutable Linux host; it installs the helper and an absent portable tmux without OS package or profile changes. Directed access review and existing-LAN sharing previews are described in [robot mesh sharing](robot-mesh-sharing.md). Sharing previews do not activate networking or establish reverse SSH enforcement.

## Removal

Full uninstall is not release-ready. Remove only `~/.local/bin/cx` when no active job needs its helper; preserve state and sessions.

[Back to README](../README.md)
