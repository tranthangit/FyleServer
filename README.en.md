# FyleServer

[Tiếng Việt](README.md) | **English**

**SFTP, FTPS & FTP Server for Windows.** FyleServer turns a Windows computer into a file transfer
server: choose folders, create accounts, grant access, start the server, then connect from another
computer with FileZilla, WinSCP, PuTTY or OpenSSH `sftp`.

![FyleServer introduction video, 28 seconds](docs/media/fyleserver-intro.webp)

The preview above is the 28-second introduction film, playing without sound; its text is in
Vietnamese. [Download it with sound (MP4, 3.6 MB)](docs/media/fyleserver-intro.mp4?raw=true).

![Overview in English: the server is running](docs/screenshots/english.png)

FyleServer serves **SFTP** (always on) and, optionally, **FTPS** and **FTP**. The three protocols
share the same accounts, folder permissions, limits and transfer history.

**Operating system**: Windows 10 and Windows 11, 64-bit (x64). The results in
[docs/TEST-RESULTS.md](docs/TEST-RESULTS.md) were produced on Windows 11; Windows 10 has not been
tested.

The interface is available in Vietnamese and English. The other screenshots in this guide show the
Vietnamese interface, and the installer, the `ctl` command line and the documents under `docs/` are
in Vietnamese for now.

## Features

**Server**

- SFTP server (SSH-2, SFTP v3) running in a **Windows Service**; closing the admin window does not
  stop the server or interrupt transfers.
- **FTP and FTPS** server next to SFTP: explicit TLS (`AUTH TLS`) on the FTP port, plus an optional
  **implicit FTPS** port (990) for older devices; passive and active mode, UTF-8, MLSD, resume
  with REST/APPE. TLS can be made mandatory so that only FTPS is accepted.
- A self-signed FTPS certificate is created for you; **import a CA-issued certificate** (PEM) in
  the app.
- Three-step **Quick setup** on first run: choose a folder, create an account, choose the address,
  port and protocols, then start the server.
- Two ways to stop the server, both implemented in the backend: **Wait until finished** or
  **Stop now**.
- Connection limit, idle-session timeout, and IP address lockout after repeated failed logins; view
  and unblock the locked addresses.

**Accounts and folders**

- Accounts are independent of Windows accounts; passwords are hashed with **Argon2id**. Each
  account sees its folder as `/` with **Read-only** or **Read/Write** access.
- **SSH public keys** (Ed25519, ECDSA, RSA from 2048 bits) for SFTP login without a password.
- **Several folders per account**: besides the main folder, each extra folder appears as a
  subfolder of `/` with its own access.
- **Per-account limits**: expiry time, allowed IP addresses or CIDR ranges, maximum upload and
  download speed, storage quota.
- **Guest accounts**: random name and password, expire and are then deleted automatically, with a
  QR code holding the address and the credentials.
- Access outside the granted folder is blocked: `..`, absolute paths, UNC, alternate data streams,
  device names, junctions and symlinks. Files are opened relative to a handle, so swapping a path
  between the check and the open does not get around it.

**Transfers and monitoring**

- Safe uploads: data goes to a temporary file and the target name is published only when the client
  closes the file successfully; uploads resume after a lost connection or a service restart.
- Live monitoring: file, account, direction, progress, speed; the history tells **Completed**,
  **Interrupted** and **Failed** apart, with a readable reason.
- List of **connected sessions** with a disconnect button for each.
- **Traffic statistics** by day and by account; **export the history to CSV**.
- **After an upload**: run a program or call a webhook for each finished upload.

**App**

- **Vietnamese or English** interface, **light or dark**, usable in a 1024 × 640 window and at
  125–150% display scaling.
- **System tray** icon and **Windows notifications** when an upload finishes.
- **Backup and restore** of settings, folders and accounts in one JSON file.
- The admin command line `fyleserver-service ctl` uses the same control channel as the interface.

## Architecture

```
crates/shared          fyle-shared    Shared data types and the IPC contract
crates/server-core     fyle-core      File sandbox, authentication, accounts, SFTP, transfer sessions
crates/server-service  fyle-service   fyleserver-service.exe: SQLite, listeners, IPC, Windows Service
desktop/src-tauri      fyle-desktop   FyleServer.exe: Tauri 2 shell
desktop/src                           React + TypeScript interface
```

- **The service is the single source of truth.** The desktop app takes a snapshot of the state and
  then receives events over the **Named Pipe** `\\.\pipe\FyleServer.Control`; it stores no business
  state of its own.
- The state of the Windows Service process is separate from the state of the SFTP listener: when
  the listener is off or fails to start, the service keeps running and can still be configured.
- SQLite (`fyleserver.db`) stores settings, folders, accounts, permissions, history and the state
  of partial uploads, with migrations numbered by `PRAGMA user_version`. Live progress is read from
  session memory and pushed to the interface at most about 2.5 times per second.
- Libraries: `russh` + `russh-sftp` (protocol), `argon2`, `rusqlite`, `windows-service`, `windows`,
  `tokio`, `tracing`, Tauri 2, React 19. Versions are locked in `Cargo.lock` and
  `desktop/pnpm-lock.yaml`.

## Build requirements

- Windows 10 or 11 (x64), Visual Studio Build Tools (MSVC) and the Windows SDK
- Rust 1.93.0 (`x86_64-pc-windows-msvc`), the version pinned in `rust-toolchain.toml`
- Node.js ≥ 22 and pnpm 11
- WebView2 Runtime (included in Windows 11; the installer downloads it if it is missing)

## Running during development

```powershell
# 1. The service in console mode (no administrator rights needed, data in .dev-data)
cargo run -p fyle-service -- console --data-dir .dev-data

# 2. The desktop app
cd desktop
pnpm install
pnpm tauri dev
```

In console mode, the user who started the process is allowed to administer it. `pnpm dev` opens the
interface in a browser with **sample data** to preview the layout; sample data is never loaded in
the desktop app.

## Building the installer

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
```

Result: `target\release\bundle\nsis\FyleServer_0.1.0_x64-setup.exe` (about 7 MB), containing
`FyleServer.exe` and `fyleserver-service.exe`. On the first run, Tauri downloads the NSIS toolchain.

## Installing and uninstalling

Run the installer (administrator rights required). The installer:

1. copies the app to `C:\Program Files\FyleServer`;
2. registers the Windows Service `FyleServer`, set to start with Windows and to run as the
   low-privilege account `NT AUTHORITY\LocalService` with a reduced privilege list;
3. creates `C:\ProgramData\FyleServer` with access for SYSTEM, Administrators and the service's own
   SID only, then starts the service.

The installer **does not open any firewall port**, and the SFTP listener stays off until you turn
it on. On uninstall, the service is stopped and removed; settings, accounts, history and the host
key are kept unless you tick “Xóa dữ liệu ứng dụng” (delete application data).

Silent install: `FyleServer_0.1.0_x64-setup.exe /S`. Silent uninstall:
`"C:\Program Files\FyleServer\uninstall.exe" /S`.

## Getting started

On the first run, click **Quick setup** on the Overview to do all three things below in one dialog.
Or do them one by one:

1. **Folders → Add folder**: choose a Windows folder with the folder dialog. The status column
   tells whether the service can read and write the folder.
2. **Accounts → Add account**: user name, password (at least 8 characters), folder, and Read-only
   or Read/Write access.
3. **Settings**: choose the listening address (all network interfaces or one LAN address) and the
   port (2222 by default). If other computers need to connect, click **Allow on the LAN** to create
   a Windows Firewall rule that accepts connections from the same subnet only, on Private and
   Domain networks. When Windows treats the current network as Public (the app warns you), or when
   clients are outside the LAN, switch the network profile to Private or click
   **Allow all networks**.
4. **Overview → Start server**. Copy the `sftp://…` address and open “Connection details and
   fingerprints” to see the SHA-256 fingerprint of the SSH host key.
5. Connect from a client and compare the fingerprint on the first connection.

### Connecting from a client

| Client | How to connect |
| --- | --- |
| OpenSSH | `sftp -P 2222 accounting@192.168.1.17` |
| WinSCP | SFTP protocol, host `192.168.1.17`, port `2222`, the account's user name and password |
| FileZilla | Host `sftp://192.168.1.17`, port `2222`, or Site Manager → SFTP protocol |
| PuTTY | `psftp -P 2222 accounting@192.168.1.17` |
| FileZilla (FTPS) | Host `ftpes://192.168.1.17`, port `21`; or Site Manager → FTP, “Require explicit FTP over TLS” |
| WinSCP (FTPS) | FTP protocol, encryption “TLS/SSL Explicit encryption”, port `21` |
| curl | `curl --ssl-reqd -k -u accounting ftp://192.168.1.17/` (drop `--ssl-reqd -k` for unencrypted FTP) |
| Implicit FTPS | FileZilla: `ftps://192.168.1.17`, port `990`. WinSCP: “TLS/SSL Implicit encryption”. curl: `curl -k -u accounting ftps://192.168.1.17/` |
| OpenSSH with a key | `sftp -i ~/.ssh/id_ed25519 -P 2222 accounting@192.168.1.17` after adding the public key to the account |
| Windows ftp.exe | `ftp 192.168.1.17` (unencrypted FTP only, active mode) |

With SFTP, the client shows a fingerprint of the form `SHA256:…` (ssh-ed25519); it must match the
value on the Overview. Only the SFTP subsystem is served: shell, exec and port forwarding are
refused.

### Turning on FTP and FTPS

Go to **Settings → FTP and FTPS** and choose one of two modes:

- **FTPS – TLS encryption required**: the client must send `AUTH TLS` before logging in and must
  encrypt the data connection as well (`PROT P`). This is the mode to use.
- **FTP and FTPS**: also accepts unencrypted connections, for older devices. Passwords and file
  contents then travel over the network in readable form.

FTP shares the listening address with SFTP, uses port 21 by default, and a range of data ports
(50000–50099 by default) for passive mode.

- **Implicit FTPS port**: turn on “Also open an implicit FTPS port” (990 by default) if you have an
  older device or program that only knows implicit connections (TLS from the first byte, `ftps://`
  addresses). This port is always encrypted. If it cannot be opened, the regular FTP port keeps
  running and the interface reports its error separately.
- **Certificate**: FTPS uses a self-signed certificate created on the first run, so clients ask
  whether to trust it; compare the **FTPS certificate fingerprint (SHA-256)** under “Connection
  details and fingerprints” on the Overview. To have clients trust it automatically, click
  **Import certificate…** in Settings, then paste or choose the PEM files of a certificate (with
  its intermediate chain) and its private key without a passphrase, issued by a CA for the server's
  domain name. The new certificate is used from the next connection on;
  **Go back to a self-signed certificate** creates a new self-signed certificate.

### SSH keys, limits, extra folders and guest accounts

All of these are on the **Accounts** screen:

- **SSH keys** (the key button): paste the contents of a `.pub` file or click **Choose key file…**.
  A client holding the matching private key logs in over SFTP without a password; FTP and FTPS
  still use the password. Each account can have up to 20 keys.
- **Extra folders** (in the account's edit dialog): each row has the name the client sees, a
  Windows folder, and its own access. A real folder with the same name in the main folder is
  hidden. Files cannot be renamed or moved from one of these folders to another; download and
  upload instead.
- **Limits** (in the account's edit dialog): expiry time, the list of allowed IP addresses or CIDR
  ranges, the maximum speed in each direction (shared by all sessions of the account) and the
  storage quota (counted over all folders of the account, including files being uploaded).
- **Guest account**: choose a folder and a lifetime; the app creates a name of the form
  `khach-xxxx` and a random password, shown once together with a QR code. The account expires by
  itself and is deleted one day later.

![A guest account that was just created, with its QR code](docs/screenshots/guest-account.png)

### After an upload: run a program or call a webhook

Under **Settings → After an upload**:

- **Run a program**: the command line is run directly as the service account, not through
  `cmd.exe`, for at most 60 seconds. Information about the file is in the environment variables
  `FYLE_FILE` (Windows path), `FYLE_PATH` (the path the client sees), `FYLE_USERNAME`,
  `FYLE_CLIENT`, `FYLE_PROTOCOL`, `FYLE_BYTES` and `FYLE_FINISHED_AT_MS`.
- **Call a webhook**: a `POST` request carrying JSON with the same information, sent with WinHTTP
  (which uses the Windows certificate store and proxy settings).
- **Try it** sends a sample event with the values currently entered, even before they are saved.

If the client uploads under a temporary name and then renames the file (WinSCP `.filepart`), the
event carries the final name.

### Statistics, CSV export, backup and restore

- **Transfers → Statistics**: a chart of uploads and downloads per day (7, 14 or 30 days) and a
  table of the accounts that transferred the most. The figures come from the transfer history, so
  clearing the history clears them too.
- **Transfers → History → Export CSV**: every row matching the current filter, UTF-8 with a BOM so
  that Excel opens it correctly.
- **Settings → Backup and restore**: a JSON file with settings, folders and accounts (hashed
  passwords, SSH public keys, limits, extra folders). The server keys, the FTPS certificate and the
  history are not included. Restoring replaces all existing accounts and folders and disconnects
  open sessions; settings that do not fit the computer (an address it does not have, a port that is
  in use) are left unchanged.

![Traffic statistics by day and by account](docs/screenshots/statistics.png)

### Language, dark theme, system tray and notifications

Under **Settings → App**: choose **Tiếng Việt** or **English**, the **Light**, **Dark** or
**Follow Windows** theme, and turn on **Minimize to the system tray when the window is closed** and
**Windows notification when an upload finishes**. The tray icon shows the status, opens the window,
and starts or stops the server. The server runs in the service, so it keeps working after the app
is closed completely; notifications only appear while the app is running.

| Dark theme | Vietnamese |
| --- | --- |
| ![Overview in the dark theme](docs/screenshots/dark.png) | ![Overview in Vietnamese](docs/screenshots/overview.png) |

### Access from the internet

By default FyleServer is meant for the LAN. To let people outside your network connect over SFTP:

1. **Settings → Access from the internet → Check**. FyleServer asks this network's router (UPnP)
   for its WAN address; the app calls no service on the internet.
   - A public address: click **Open the port on the router**, then send the `sftp://…` address
     that appears to the people outside.
   - An address shared by your provider (CGNAT, the 100.64.0.0/10 range) or a private address
     (another router sits in front): opening the port has no effect. Ask your provider for a
     public IPv4 address, or use a private network such as Tailscale.
   - A router without UPnP: forward the SFTP port (TCP) to this computer on the router yourself.
2. **Settings → Windows Firewall → Allow all networks**: the LAN rule blocks every address outside
   the subnet.

Only the SFTP port is opened; FTP and FTPS are not opened to the internet this way. Once the
server is open to the internet it will be probed for passwords all the time: use strong passwords
or SSH keys.

## Transfer behavior

| Situation | Behavior |
| --- | --- |
| Uploading a new file, or overwriting (opened with TRUNCATE) | Data is written to a temporary file `.~fyle-….part` in the same folder (hidden from clients). The target name appears, or is replaced, only when the client closes the file successfully. |
| The target file already exists | The old version stays intact and can still be downloaded until the new one is closed; at that point it is replaced atomically. |
| The client uses its own temporary name and then renames (WinSCP `.filepart`) | The file is written in place under the name the client chose; the history records the upload under the final name. |
| Two sessions write the same target | The later session is refused when it opens the file. |
| Connection lost during an upload | The history records **Interrupted**. The part received is kept (for up to 7 days), tied to the account and the target path; only that account sees the partial file under the target name. |
| Resume | Upload: `reput` in OpenSSH and psftp. Download: `reget` in OpenSSH. A resumed transfer only sends the missing part. |
| Disk full, missing NTFS permission, path changed | The transfer is recorded as **Failed** with the reason; the target name is not replaced by partial data. |
| Upload over FTP/FTPS | FTP has no “close file” command: the file is published when the client closes the data connection while the control connection is still alive. With FTPS the rule is the same even when the client does not send TLS close_notify (many common clients do not). If the client quits half-way, the upload is recorded as **Interrupted** and the part received is kept. |
| Resume over FTP/FTPS | Upload: `SIZE` then `REST` + `STOR`, or `APPE` (for example `curl -C - -T`). Download: `REST` + `RETR`. `STOR` without `REST` starts over. A resume position beyond what the server has is refused. |
| Rename over FTP (`RNFR`/`RNTO`) | An existing target file is replaced, as on Unix FTP servers. |
| FTP data type | Data is always transferred as-is in binary, even when the client selects `TYPE A`. |
| Total size of an upload | SFTP gives no reliable total size, so only the bytes transferred and the speed are shown; downloads show a percentage. |
| Stopping the server during transfers | **Wait until finished**: stops accepting new connections, opens no more files, and disconnects each session when its transfer is done. **Stop now**: disconnects every session; files being uploaded are kept as partial files to be resumed. |
| Disabling or deleting an account, changing its folder | The account's open sessions are disconnected at once. |
| Lowering access to Read-only | Takes effect at once for open sessions: an upload in progress stops and is not published. |
| Resetting a password | Open sessions continue, unless you choose to disconnect them. |
| The account expires | Open sessions are disconnected at the moment of expiry; a transfer in progress records the reason “The account expired”. |
| The storage quota is reached | Uploads are refused and the part received is kept as a partial file; reading and deleting still work. |
| Speed limit | Shared by all sessions of the account, and applied at once to open sessions. |
| Renaming between two folders of one account | Refused: each extra folder is a separate Windows folder. |
| Adding, removing or relocating an extra folder | The account's open sessions are disconnected; partial uploads in a removed folder are dropped. Files already on disk are not deleted. Changing only the access of a folder does not disconnect sessions, and the new access applies at once. |

Supported OpenSSH extensions: `posix-rename`, `statvfs`, `fstatvfs`, `fsync`, `limits`. Symlinks
and hardlinks are not supported.

## Security

- Passwords are stored only as salted Argon2id hashes; passwords and private keys are never written
  to the log. A failed login takes the same time whether or not the account exists.
- The Ed25519 SSH host key is created on the first run and stored in
  `keys\ssh_host_ed25519_key`. If the file is damaged, the service refuses to start instead of
  silently creating a new key.
- Control channel: the pipe is created with `PIPE_REJECT_REMOTE_CLIENTS` and an ACL that denies
  network logon tokens. The service verifies the caller's identity from the Windows token of the
  connection. Only an **elevated local administrator** may change settings, accounts and
  permissions; other users can only view the status.
- FTPS: a self-signed ECDSA P-256 certificate is stored in `keys\ftps_cert.pem` and
  `keys\ftps_key.pem`; an imported certificate replaces these two files. On import, an expired
  certificate, a private key that does not match, or one with a passphrase is refused and the
  certificate in use does not change. If the files are damaged, the service refuses to start
  instead of silently changing the fingerprint. TLS 1.2 and 1.3 through `rustls`.
- Account SSH keys: only public keys are stored; a private key pasted by mistake is refused.
- Guest accounts: the password is shown once at creation; after that only the hash remains.
- A backup file contains the password hashes of every account: only an administrator can export
  it, and it needs to be kept in a safe place.
- After-upload actions: the program is run directly, not through a shell; file names chosen by the
  client only travel in environment variables, so they cannot inject commands.
- FTP: data connections are only accepted from, or opened to, the exact address of the client on
  the control connection (against data-connection hijacking and FTP bounce); commands sent ahead
  of the TLS handshake are not executed.
- Listeners use `SO_EXCLUSIVEADDRUSE`; FyleServer never opens a port to the internet by itself and
  never creates a firewall rule by itself.

## Admin command line

`fyleserver-service.exe` sits next to the app. Commands that change something need a
“Run as administrator” command window when the service runs as a Windows Service.

```powershell
fyleserver-service ctl status
fyleserver-service ctl add-account accounting --folder "D:\Shared\Accounting" --access rw
fyleserver-service ctl set-account accounting --disable
fyleserver-service ctl passwd accounting --disconnect
fyleserver-service ctl settings --listen 192.168.1.17 --port 2222
fyleserver-service ctl settings --ftp ftps --ftp-port 21 --ftp-passive 50000-50099   # off | ftps | ftp
fyleserver-service ctl settings --ftps-implicit-port 990        # 0 turns the implicit FTPS port off
fyleserver-service ctl settings --hook-command "C:\Tools\scan.exe" --hook-url "http://192.168.1.5:8080/hook"
fyleserver-service ctl import-cert --cert fullchain.pem --key privkey.pem
fyleserver-service ctl reset-cert                               # create a new self-signed certificate
fyleserver-service ctl add-key accounting --file id_ed25519.pub
fyleserver-service ctl del-key accounting SHA256:…
fyleserver-service ctl add-mount accounting --name "Shared" --folder "E:\Shared" --access rw
fyleserver-service ctl del-mount accounting "Shared"
fyleserver-service ctl set-account accounting --expires-in 7d --allow-ip 192.168.1.0/24 --max-upload 2048 --max-download 4096 --quota 500
fyleserver-service ctl add-guest --folder "D:\Shared\Guests" --expires-in 1d
fyleserver-service ctl kick 12                                  # disconnect session 12
fyleserver-service ctl unblock 192.168.1.30
fyleserver-service ctl traffic --days 14
fyleserver-service ctl backup --out fyleserver-backup.json
fyleserver-service ctl restore --file fyleserver-backup.json
fyleserver-service ctl start
fyleserver-service ctl stop          # waits for transfers in progress; add --now to stop at once
fyleserver-service ctl history --limit 20
fyleserver-service ctl watch         # follow events

fyleserver-service install | uninstall [--purge-data] | start | stop | service-status
fyleserver-service firewall status | allow [--scope lan|any] | remove
fyleserver-service internet status | open | close --port <SFTP port>
```

When `--password` is not given, the password is read from stdin so that it does not end up in the
command history.

## Data and logs

| | Windows Service | Console mode |
| --- | --- | --- |
| Data folder | `C:\ProgramData\FyleServer` | `%LOCALAPPDATA%\FyleServer\console` or `--data-dir` |
| Database | `fyleserver.db` | same |
| Host key | `keys\ssh_host_ed25519_key` | same |
| FTPS certificate | `keys\ftps_cert.pem`, `keys\ftps_key.pem` | same |
| Logs | `logs\fyleserver.<date>.log` (JSON, kept for 14 days) | plus a short form on screen |

The environment variable `FYLESERVER_LOG` sets the log level (for example `debug`).

## Troubleshooting

The messages below are quoted from the English interface where one exists.

| Symptom | Cause and fix |
| --- | --- |
| “Could not start” because the port is in use by another program | Another program holds the port (port 22 is usually held by OpenSSH Server or another SSH server). Change the port in **Settings** or close the program that is named. |
| A folder shows “No permission” or “Readable only” | The account that runs the service has no rights on the folder (common with folders in a user profile such as Desktop or Documents). Click “How to grant access to the service” to get the command, for example `icacls "D:\Shared" /grant "NT SERVICE\FyleServer:(OI)(CI)M"`, run it as administrator, then click **Check again**. |
| Other computers cannot connect, this one can | Windows Firewall is blocking. Go to **Settings → Allow on the LAN**. That rule only applies to Private and Domain networks: if Windows treats the current network as Public, the app warns you; switch the network profile to Private or click **Allow all networks**. Check that the listening address is not `127.0.0.1`. |
| People outside the network cannot connect | See **Settings → Access from the internet → Check**: the app tells whether the router has a public address, whether the port is open, and whether the firewall allows it. Behind CGNAT the port cannot be opened; see “Access from the internet”. |
| The FyleServer service is not installed or not running | Click the install or start button in the app (administrator rights required), or run `fyleserver-service install`. Look for errors in `C:\ProgramData\FyleServer\logs`. |
| “You are viewing in read-only mode” | The app is not elevated. Click **Open as administrator**. |
| “Incompatible versions” | The app and the service come from two different builds. Run the installer again. |
| The client warns that the host key changed | The host key only changes when the data folder is deleted or replaced. Compare the fingerprint on the Overview before accepting. |
| Login is refused with the correct password | The client's IP address is temporarily locked after repeated failures (5 attempts and 5 minutes by default; unblock under **Settings → Limits**), the account is disabled or expired, or the client's address is not in the account's list of allowed addresses. |
| FTP reports that the port could not be opened while SFTP keeps running | The FTP port (21 by default) is held by another program, usually the IIS FTP service. Change the port under **Settings → FTP and FTPS**. |
| An FTP client logs in but cannot list or transfer | A firewall between the two computers blocks the data port range. The rule created by FyleServer covers that range; with another firewall, open the FTP port and the whole data port range. |
| An FTPS client warns about an untrusted certificate | The certificate is self-signed. Compare the SHA-256 fingerprint on the Overview and accept it, or import a CA-issued certificate under **Settings → FTPS certificate**. |
| An older device can only connect with “Implicit FTP over TLS” | Turn on **Also open an implicit FTPS port** under **Settings → FTP and FTPS** and point the device at that port (990 by default). |
| Uploads are refused although the disk has free space | The account has reached its storage quota (the summary line under the account's folder on the Accounts screen tells how much is used), or that folder only has Read-only access. |
| Uploads or downloads are unusually slow | The account has a speed limit; the limit is shared by all sessions of the account. |
| “530 This server requires TLS” | FTP is in TLS-required mode. Turn on “explicit FTP over TLS” in the client, or switch to the “FTP and FTPS” mode. |
| A partial upload cannot be resumed | Use the client's resume command (`reput`); uploading again from the start replaces the partial file. Partial files are removed after 7 days. |

## Testing

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cd desktop; pnpm typecheck; pnpm build; cd ..
node scripts\i18n_check.mjs                    # the English dictionary is complete and its placeholders match

python scripts\real_client_tests.py            # real SFTP/FTP/FTPS clients against the service in console mode
node scripts\ui_e2e.mjs --profile release      # drives the real desktop app through WebView2
powershell -File scripts\installer_smoke_test.ps1   # install → transfer → restart → uninstall (administrator rights required)
```

- `cargo test`: the file sandbox (traversal, junctions, ADS, device names, path-swap races),
  authentication, SQLite and migrations, listeners, and in-process end-to-end tests of the SFTP,
  FTP/FTPS and IPC protocols.
- `real_client_tests.py` runs OpenSSH `sftp`, PuTTY `psftp`, WinSCP and FileZilla's SFTP engine
  (`fzsftp`); for FTP/FTPS it runs curl, WinSCP, Windows `ftp.exe` and Python's `ftplib`: login,
  permissions, folder isolation, Vietnamese file names, SHA-256, concurrent transfers, existing
  target files, lost connections, resume, both ways of stopping, restarts, a port in use, missing
  NTFS permissions.
- `ui_e2e.mjs` opens the real desktop app, clicks and types through the Chrome DevTools Protocol,
  drives the Windows folder, open-file and save-file dialogs, and transfers files with OpenSSH and
  curl at the same time; it saves a screenshot of each step and of several window sizes to
  `.test-data\ui-e2e`.
- `.github/workflows/ci.yml` runs the steps above on a Windows runner, builds the installer and
  runs `installer_smoke_test.ps1`.

The latest real results, and what has not been verified, are recorded in
[docs/TEST-RESULTS.md](docs/TEST-RESULTS.md) (in Vietnamese).

## Roadmap

- Code signing for the installer and the executables (needs a code-signing certificate); until
  then, Windows SmartScreen warns when an installer downloaded from the internet is run.
- In-app updates (needs a place to host the updates).
- A button in the app that grants the service NTFS permissions on a folder.
- An English installer and an English `ctl` command line.

See also [docs/ROADMAP.md](docs/ROADMAP.md) (in Vietnamese).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) (in Vietnamese): code layout, check commands, pitfalls
already met, and conventions.

## License

The FyleServer source code is published under the
[PolyForm Noncommercial License 1.0.0](LICENSE.md): you may use, modify and share it for
**noncommercial** purposes. Commercial use needs a separate license from the author.

Copyright (c) 2026 Tran Thang.

The introduction video uses the track “Talent in the Air” from Mixkit under the
[Mixkit Stock Music Free License](https://mixkit.co/license/#musicFree); the license above does not
apply to that track.
