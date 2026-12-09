#!/usr/bin/env python3
"""Kiểm thử FyleServer bằng máy khách SFTP thật.

Chạy service ở chế độ console với thư mục dữ liệu tạm, rồi dùng OpenSSH sftp,
PuTTY psftp và WinSCP để kiểm tra đăng nhập, phân quyền, cô lập thư mục, tên tệp
tiếng Việt, đối chiếu SHA-256, truyền đồng thời, mất kết nối, tiếp tục truyền,
hai kiểu dừng máy chủ và việc lưu trạng thái qua lần khởi động lại.

Với FileZilla, kịch bản điều khiển trực tiếp fzsftp.exe (bộ máy SFTP của FileZilla)
để kiểm tra bắt tay SSH, đăng nhập, liệt kê và quản lý tệp. Truyền tệp bằng FileZilla
cần giao diện của nó nên không nằm trong kịch bản này.

Đăng nhập bằng khóa SSH được kiểm bằng OpenSSH (`sftp -i`), WinSCP và psftp với khóa do
ssh-keygen tạo ra.

FTP và FTPS được kiểm bằng curl, WinSCP, ftp.exe của Windows (chế độ chủ động) và
ftplib của Python.

    python scripts/real_client_tests.py [--exe target/debug/fyleserver-service.exe]

Máy khách nào không có trên máy sẽ được ghi là SKIP.
"""

import argparse
import ftplib
import hashlib
import http.server
import json
import os
import queue
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import threading
import time
import urllib.parse
from pathlib import Path

# Tên bước kiểm thử viết bằng tiếng Việt: đầu ra phải là UTF-8 kể cả khi bảng mã của console là
# cp1252, như trên runner của GitHub Actions.
for _stream in (sys.stdout, sys.stderr):
    _stream.reconfigure(encoding="utf-8", errors="replace")

ROOT = Path(__file__).resolve().parent.parent
PIPE = r"\\.\pipe\FyleServer.RealClientTest"
PORT = 2223
FTP_PORT = 2124
IMPLICIT_PORT = 2990
FTP_PASSIVE = (50200, 50219)
HOST = "127.0.0.1"
PW = {"ketoan": "MatKhau-KeToan-1", "kho": "MatKhau-Kho-2024"}
VN_NAME = "Báo cáo quý 3 – bản cuối.txt"
VN_DIR = "Thư mục dự án"

results = []


def record(name, ok, detail=""):
    results.append((name, ok, detail))
    mark = {True: "PASS", False: "FAIL", None: "SKIP"}[ok]
    print(f"[{mark}] {name}" + (f" - {detail}" if detail else ""), flush=True)


def check(name, condition, detail=""):
    record(name, bool(condition), "" if condition else detail)


def kill_tree(proc):
    """Tắt một máy khách cùng các tiến trình con của nó.

    sftp.exe chạy ssh.exe làm tiến trình con, và chính ssh.exe mới giữ kết nối. Chỉ tắt
    sftp.exe có thể để lại ssh.exe giữ phiên mở, khiến máy chủ còn một lượt truyền treo
    trong lúc nhóm kiểm thử kế tiếp đã bắt đầu.
    """
    subprocess.run(["taskkill", "/F", "/T", "/PID", str(proc.pid)], capture_output=True)
    try:
        proc.wait(10)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


class Harness:
    def __init__(self, exe):
        self.exe = str(exe)
        # resolve(): thư mục tạm có thể mang tên rút gọn 8.3 (RUNNER~1), còn service báo tên đầy đủ.
        self.work = Path(tempfile.mkdtemp(prefix="fyle-real-")).resolve()
        self.data = self.work / "data"
        self.client = self.work / "client"
        self.shares = {name: self.work / f"share-{name}" for name in PW}
        for path in [self.client, *self.shares.values()]:
            path.mkdir(parents=True)
        self.server = None
        self.askpass = self.work / "askpass.cmd"
        self.askpass.write_text("@echo %FYLE_PW%\r\n", encoding="ascii")
        self.sftp = self._find("sftp.exe", [r"C:\Windows\System32\OpenSSH\sftp.exe"])
        self.ssh = self._find("ssh.exe", [r"C:\Windows\System32\OpenSSH\ssh.exe"])
        self.psftp = self._find("psftp.exe", [r"C:\Program Files (x86)\PuTTY\psftp.exe",
                                              r"C:\Program Files\PuTTY\psftp.exe"])
        self.winscp = self._find("WinSCP.com", [r"C:\Program Files (x86)\WinSCP\WinSCP.com",
                                                r"C:\Program Files\WinSCP\WinSCP.com"])
        self.fzsftp = self._find("fzsftp.exe", [r"C:\Program Files\FileZilla FTP Client\fzsftp.exe"])
        self.curl = self._find("curl.exe", [r"C:\Windows\System32\curl.exe"])
        self.keygen = self._find("ssh-keygen.exe", [r"C:\Windows\System32\OpenSSH\ssh-keygen.exe"])
        self.ftp_exe = self._find("ftp.exe", [r"C:\Windows\System32\ftp.exe"])
        self.tls_fingerprint = ""
        self.kept_key = None
        self.fingerprint = ""

    @staticmethod
    def _find(name, candidates):
        for candidate in candidates:
            if os.path.exists(candidate):
                return candidate
        return shutil.which(name)

    # ----- service -----

    def start_server(self):
        log = open(self.work / "server.log", "ab")
        self.server = subprocess.Popen(
            [self.exe, "console", "--data-dir", str(self.data), "--pipe", PIPE],
            stdout=log, stderr=log, stdin=subprocess.DEVNULL)
        for _ in range(100):
            try:
                status = self.ctl("status")
                self.fingerprint = status["status"]["host_key"]["fingerprint_sha256"]
                return status
            except Exception:
                time.sleep(0.1)
        raise RuntimeError("service did not start")

    def kill_server(self):
        if self.server:
            self.server.kill()
            self.server.wait()
            self.server = None

    def ctl(self, *args, expect_error=False):
        proc = subprocess.run([self.exe, "ctl", "--pipe", PIPE, *args],
                              capture_output=True, text=True, encoding="utf-8")
        if expect_error:
            return proc.returncode, proc.stderr.strip()
        if proc.returncode != 0:
            raise RuntimeError(proc.stderr.strip())
        return json.loads(proc.stdout)

    def live(self):
        return self.ctl("snapshot")["snapshot"]["live"]

    def listener(self):
        return self.ctl("snapshot")["snapshot"]["status"]["listener"]

    def history(self, limit=50):
        return self.ctl("history", "--limit", str(limit))["entries"]

    def wait_for(self, predicate, timeout=20.0, step=0.1):
        deadline = time.time() + timeout
        while time.time() < deadline:
            value = predicate()
            if value:
                return value
            time.sleep(step)
        return None

    # ----- máy khách -----

    def _ssh_env(self, user):
        env = dict(os.environ)
        env.update(SSH_ASKPASS=str(self.askpass), SSH_ASKPASS_REQUIRE="force",
                   DISPLAY="fyle", FYLE_PW=PW.get(user, "wrong-password"))
        return env

    def _ssh_opts(self):
        return ["-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=NUL",
                "-o", "PreferredAuthentications=password", "-o", "NumberOfPasswordPrompts=1",
                "-o", "LogLevel=ERROR"]

    def sftp_popen(self, user, commands, limit_kbit=None, password=None):
        env = self._ssh_env(user)
        if password is not None:
            env["FYLE_PW"] = password
        args = [self.sftp, "-P", str(PORT), *self._ssh_opts()]
        if limit_kbit:
            args += ["-l", str(limit_kbit)]
        args.append(f"{user}@{HOST}")
        proc = subprocess.Popen(args, cwd=self.client, env=env, stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        proc.stdin.write(("\n".join(commands) + "\n").encode("utf-8"))
        proc.stdin.close()
        return proc

    def sftp_run(self, user, commands, password=None, timeout=120):
        proc = self.sftp_popen(user, commands, password=password)
        try:
            output = proc.stdout.read().decode("utf-8", "replace")
            proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            kill_tree(proc)
            return -1, "timeout"
        return proc.returncode, output

    def make_key(self, name, *options):
        """Tạo một cặp khóa SSH không có passphrase bằng ssh-keygen; trả đường dẫn khóa riêng."""
        key = self.work / name
        subprocess.run([self.keygen, "-q", *options, "-N", "", "-C", f"{name}@kiem-thu", "-f", str(key)],
                       check=True, capture_output=True)
        return key

    def key_fingerprint(self, key):
        out = subprocess.run([self.keygen, "-lf", f"{key}.pub"], capture_output=True, text=True, check=True).stdout
        return out.split()[1]

    def sftp_key_run(self, user, key, commands, timeout=120):
        """OpenSSH sftp chỉ được dùng đúng một khóa riêng, không hỏi mật khẩu."""
        batch = self.work / "sftp-key.txt"
        batch.write_text("\n".join(commands) + "\n", encoding="utf-8")
        proc = subprocess.run(
            [self.sftp, "-P", str(PORT), "-i", str(key), "-b", str(batch),
             "-o", "IdentitiesOnly=yes", "-o", "IdentityAgent=none", "-o", "PreferredAuthentications=publickey",
             "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=NUL", "-o", "LogLevel=ERROR",
             f"{user}@{HOST}"],
            cwd=self.client, capture_output=True, timeout=timeout)
        return proc.returncode, (proc.stdout + proc.stderr).decode("utf-8", "replace")

    def psftp_run(self, user, commands, timeout=120):
        script = self.work / "psftp.txt"
        script.write_text("\n".join(commands) + "\n", encoding="utf-8")
        proc = subprocess.run(
            [self.psftp, "-P", str(PORT), "-l", user, "-pw", PW[user], "-batch", "-be",
             "-hostkey", self.fingerprint, "-b", str(script), HOST],
            cwd=self.client, capture_output=True, timeout=timeout)
        return proc.returncode, (proc.stdout + proc.stderr).decode("utf-8", "replace")

    def fzsftp_run(self, user, commands, password=None, timeout=40):
        """Điều khiển fzsftp.exe, bộ máy SFTP của FileZilla, theo giao thức dòng lệnh của nó.

        Kịch bản đóng vai giao diện FileZilla: cấp hạn mức băng thông khi fzsftp hỏi
        ('@' và 'A'), xác nhận host key ('9'; trả lời 'n' là tin một lần, không lưu vào
        máy) và gửi mật khẩu ('<'). Lệnh truyền tệp của fzsftp trao đổi dữ liệu với giao
        diện FileZilla qua vùng nhớ chia sẻ nên không điều khiển được từ đây; phần này
        kiểm thử bắt tay SSH, đăng nhập, liệt kê và quản lý tệp.
        """
        proc = subprocess.Popen([self.fzsftp, "-v"], stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        tokens = queue.Queue()

        def reader():
            pending = b""
            while True:
                chunk = proc.stdout.read1(65536)
                if not chunk:
                    tokens.put(None)
                    return
                pending += chunk
                while pending:
                    # Yêu cầu hạn mức là một ký tự đơn, không có xuống dòng.
                    if pending[:1] in (b"@", b"A"):
                        tokens.put(pending[:1].decode())
                        pending = pending[1:].lstrip(b"\r\n")
                        continue
                    cut = pending.find(b"\n")
                    if cut < 0:
                        break
                    tokens.put(pending[:cut].decode("utf-8", "replace").rstrip("\r"))
                    pending = pending[cut + 1:]

        threading.Thread(target=reader, daemon=True).start()
        deadline = time.time() + timeout

        def token():
            while time.time() < deadline:
                try:
                    return tokens.get(timeout=0.2)
                except queue.Empty:
                    continue
            return None

        def send(text):
            proc.stdin.write((text + "\n").encode("utf-8"))
            proc.stdin.flush()

        outcome = {"logged_in": False, "fingerprint": None, "results": [], "log": []}
        todo = list(commands)
        current, entries, errors, asked_password = None, [], [], False
        send(f"open {user}@{HOST} {PORT}")
        try:
            while True:
                line = token()
                if line is None:
                    break
                kind, text = line[:1], line[1:]
                if kind == "@":
                    send("-0-")
                elif kind == "A":
                    send("-1-")
                elif kind == "8":  # một mục trong danh sách: dòng mô tả, thời gian, tên
                    token()
                    entries.append(token())
                elif kind in ("9", ":", ";"):  # hỏi về host key; dòng kế tiếp là cổng
                    token()
                    send("n")
                elif kind == "I":
                    outcome["fingerprint"] = text.split()[-1]
                elif kind == "<":
                    if asked_password:
                        break  # mật khẩu bị từ chối và fzsftp hỏi lại
                    asked_password = True
                    send(password if password is not None else PW[user])
                elif kind == "2":
                    errors.append(text)
                elif kind in ("0", "1"):
                    if kind == "0" and not outcome["logged_in"]:
                        continue  # dòng chào "fzSftp started"
                    ok = kind == "0" or text == "1"
                    if not outcome["logged_in"]:
                        if not ok:
                            break
                        outcome["logged_in"] = True
                    else:
                        outcome["results"].append({
                            "command": current, "ok": ok, "entries": entries,
                            "text": text if kind == "0" else "; ".join(errors)})
                    entries, errors = [], []
                    if not todo:
                        break
                    current = todo.pop(0)
                    send(current)
                else:
                    outcome["log"].append(line)
        finally:
            kill_tree(proc)
        return outcome

    # ----- FTP và FTPS -----

    def ftp_status(self):
        return self.ctl("snapshot")["snapshot"]["status"]["ftp"]

    @staticmethod
    def ftp_url(remote=""):
        return f"ftp://{HOST}:{FTP_PORT}/" + urllib.parse.quote(remote)

    def curl_args(self, user, tls=False, password=None):
        args = [self.curl, "-sS", "--user", f"{user}:{password or PW[user]}"]
        # Chứng chỉ của máy chủ là tự ký nên curl không kiểm chuỗi tin cậy (-k).
        return args + (["--ssl-reqd", "-k"] if tls else [])

    def curl_run(self, user, *args, tls=False, password=None, timeout=180):
        proc = subprocess.run(self.curl_args(user, tls, password) + list(args), cwd=self.client,
                              capture_output=True, timeout=timeout)
        output = (proc.stdout + proc.stderr).decode("utf-8", "replace").strip()
        return proc.returncode, output

    def curl_popen(self, user, *args, tls=False):
        return subprocess.Popen(self.curl_args(user, tls) + list(args), cwd=self.client,
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def ftplib_login(self, user, password=None, tls=False):
        """Đăng nhập bằng ftplib của Python. Với tls=True: AUTH TLS rồi PROT P trước khi đăng nhập."""
        if tls:
            context = ssl.create_default_context()
            context.check_hostname = False
            context.verify_mode = ssl.CERT_NONE
            client = ftplib.FTP_TLS(context=context)
        else:
            client = ftplib.FTP()
        client.encoding = "utf-8"
        client.connect(HOST, FTP_PORT, timeout=30)
        if tls:
            client.auth()
            client.prot_p()
        client.login(user, PW[user] if password is None else password)
        return client

    def ftp_transfer(self, name):
        """Lượt truyền FTP đang chạy của tệp `name`, nếu có."""
        return next((t for t in self.live()["transfers"] if t["file_name"] == name), None)

    def ftp_entry(self, path, predicate=lambda entry: True):
        """Dòng lịch sử mới nhất của `path` thỏa điều kiện (đợi tới khi có)."""
        def find():
            return next((e for e in self.history(80)
                         if e["path"] == path and e["status"] != "active" and predicate(e)), None)
        return self.wait_for(find, timeout=20) or {}

    def winscp_ftp(self, url_options, commands, timeout=180):
        script = self.work / "winscp-ftp.txt"
        lines = ["option batch abort", "option confirm off", f"open {url_options}", *commands, "exit"]
        script.write_text("\n".join(lines) + "\n", encoding="utf-8")
        proc = subprocess.run([self.winscp, "/ini=nul", f"/script={script}"], cwd=self.client,
                              capture_output=True, timeout=timeout)
        return proc.returncode, proc.stdout.decode("utf-8", "replace")

    def winscp_run(self, user, commands, timeout=180):
        script = self.work / "winscp.txt"
        key = self.fingerprint.split(":", 1)[1]
        lines = ["option batch abort", "option confirm off",
                 f'open sftp://{user}:{PW[user]}@{HOST}:{PORT}/ -hostkey="ssh-ed25519 255 {key}"',
                 f'lcd "{self.client}"', *commands, "exit"]
        script.write_text("\n".join(lines) + "\n", encoding="utf-8-sig")
        proc = subprocess.run([self.winscp, "/ini=nul", f"/script={script}"],
                              capture_output=True, timeout=timeout)
        return proc.returncode, proc.stdout.decode("utf-8", "replace")


def make_file(path, size):
    with open(path, "wb") as handle:
        remaining = size
        while remaining > 0:
            block = os.urandom(min(remaining, 1 << 20))
            handle.write(block)
            remaining -= len(block)


def test_accounts_and_login(h):
    for user, access in (("ketoan", "rw"), ("kho", "ro")):
        h.ctl("add-account", user, "--folder", str(h.shares[user]), "--access", access,
              "--password", PW[user])
    code, error = h.ctl("add-account", "KETOAN", "--folder", str(h.shares["kho"]),
                        "--password", "abcdefgh1", expect_error=True)
    check("tên đăng nhập trùng bị từ chối", code != 0 and "username_taken" in error, error)
    h.ctl("settings", "--listen", HOST, "--port", str(PORT), "--login-max-failures", "50")
    status = h.ctl("start")["status"]["listener"]
    check("listener chạy trên địa chỉ đã chọn",
          status["state"] == "running" and status["bound_address"] == f"{HOST}:{PORT}", str(status))

    code, out = h.sftp_run("ketoan", ["pwd"])
    check("OpenSSH: đăng nhập đúng mật khẩu", code == 0 and "Remote working directory: /" in out, out)
    code, out = h.sftp_run("ketoan", ["pwd"], password="sai-mat-khau-123")
    check("OpenSSH: sai mật khẩu bị từ chối", code != 0 and "Remote working directory" not in out, out)
    code, out = h.sftp_run("khongco", ["pwd"], password="abcdefgh1")
    check("OpenSSH: tài khoản không tồn tại bị từ chối", code != 0, out)

    h.ctl("set-account", "kho", "--disable")
    code, out = h.sftp_run("kho", ["pwd"])
    check("tài khoản bị vô hiệu hóa không đăng nhập được", code != 0, out)
    h.ctl("set-account", "kho", "--enable")
    code, out = h.sftp_run("kho", ["pwd"])
    check("bật lại tài khoản thì đăng nhập được", code == 0, out)

    proc = subprocess.run([h.ssh, "-p", str(PORT), *h._ssh_opts(), f"ketoan@{HOST}", "whoami"],
                          env=h._ssh_env("ketoan"), capture_output=True, stdin=subprocess.DEVNULL,
                          timeout=30)
    check("exec/shell bị từ chối", proc.returncode != 0 and b"trant" not in proc.stdout,
          proc.stdout.decode("utf-8", "replace"))


def test_vietnamese_roundtrip(h):
    source = h.client / VN_NAME
    source.write_text("Trường Sơn Đông, Trường Sơn Tây – nội dung có dấu.\n", encoding="utf-8")
    make_file(h.client / "du-lieu.bin", 8 * 1024 * 1024)
    expected = sha256(source)
    big = sha256(h.client / "du-lieu.bin")

    code, out = h.sftp_run("ketoan", [
        f'mkdir "{VN_DIR}"', f'put "{VN_NAME}" "{VN_DIR}/{VN_NAME}"', "put du-lieu.bin",
        f'get "{VN_DIR}/{VN_NAME}" openssh-vn.txt', "get du-lieu.bin openssh-big.bin",
        f'ls "{VN_DIR}"'])
    on_disk = h.shares["ketoan"] / VN_DIR / VN_NAME
    check("OpenSSH: tải lên tệp tên tiếng Việt, SHA-256 khớp trên đĩa",
          on_disk.exists() and sha256(on_disk) == expected, out)
    check("OpenSSH: tải xuống lại, SHA-256 khớp",
          sha256(h.client / "openssh-vn.txt") == expected
          and sha256(h.client / "openssh-big.bin") == big, out)
    check("OpenSSH: liệt kê hiển thị đúng tên tiếng Việt", VN_NAME in out, out)

    if h.psftp:
        # psftp đọc tên tệp cục bộ theo bảng mã ANSI của Windows nên không mở được tên
        # tiếng Việt ở phía máy khách; tên phía máy chủ vẫn được gửi nguyên dạng UTF-8.
        shutil.copyfile(source, h.client / "vn-ascii.txt")
        code, out = h.psftp_run("ketoan", [
            f'put vn-ascii.txt "{VN_DIR}/psftp – {VN_NAME}"',
            f'get "{VN_DIR}/psftp – {VN_NAME}" psftp-vn.txt', "get du-lieu.bin psftp-big.bin"])
        target = h.shares["ketoan"] / VN_DIR / f"psftp – {VN_NAME}"
        check("psftp: tải lên/xuống tên tiếng Việt, SHA-256 khớp",
              code == 0 and target.exists() and sha256(target) == expected
              and sha256(h.client / "psftp-vn.txt") == expected
              and sha256(h.client / "psftp-big.bin") == big, out)
    else:
        record("psftp: tải lên/xuống tên tiếng Việt", None, "không có psftp")

    if h.winscp:
        code, out = h.winscp_run("ketoan", [
            f'put "{VN_NAME}" "/{VN_DIR}/winscp – {VN_NAME}"',
            'put "du-lieu.bin" "/winscp-big.bin"',
            f'get "/{VN_DIR}/winscp – {VN_NAME}" "winscp-vn.txt"',
            'get "/winscp-big.bin" "winscp-big.bin"'])
        target = h.shares["ketoan"] / VN_DIR / f"winscp – {VN_NAME}"
        check("WinSCP: tải lên/xuống tên tiếng Việt, SHA-256 khớp",
              code == 0 and target.exists() and sha256(target) == expected
              and sha256(h.shares["ketoan"] / "winscp-big.bin") == big
              and sha256(h.client / "winscp-vn.txt") == expected
              and sha256(h.client / "winscp-big.bin") == big, out[-600:])
        renamed = [e for e in h.history() if e.get("renamed_to") == "/winscp-big.bin"]
        check("WinSCP: tên tạm .filepart được ghi nhận là đã đổi sang tên cuối",
              len(renamed) == 1 and renamed[0]["path"].endswith(".filepart")
              and renamed[0]["status"] == "completed", str(renamed))
    else:
        record("WinSCP: tải lên/xuống tên tiếng Việt", None, "không có WinSCP")

    leftovers = [p.name for p in h.shares["ketoan"].rglob("*") if p.name.startswith(".~fyle-")]
    check("không còn tệp tạm sau khi tải lên xong", not leftovers, str(leftovers))


def test_ssh_keys(h):
    if not h.keygen:
        record("đăng nhập bằng khóa SSH", None, "không có ssh-keygen.exe")
        return
    ed = h.make_key("id_ed25519", "-t", "ed25519")
    rsa = h.make_key("id_rsa", "-t", "rsa", "-b", "3072")
    ecdsa = h.make_key("id_ecdsa", "-t", "ecdsa", "-b", "256")
    stranger = h.make_key("id_la", "-t", "ed25519")
    weak = h.make_key("id_rsa_1024", "-t", "rsa", "-b", "1024")

    code, out = h.sftp_key_run("ketoan", ed, ["pwd"])
    check("khóa SSH: khóa chưa được cấp thì không đăng nhập được", code != 0, out)

    # Ba cách đưa khóa vào: tệp .pub, dòng khóa, và tệp RFC 4716 (định dạng PuTTYgen lưu ra).
    added = h.ctl("add-key", "ketoan", "--file", f"{ed}.pub")["account"]["keys"]
    h.ctl("add-key", "ketoan", "--key", Path(f"{rsa}.pub").read_text(encoding="utf-8"))
    rfc4716 = h.work / "ecdsa-rfc4716.pub"
    rfc4716.write_bytes(subprocess.run([h.keygen, "-e", "-f", f"{ecdsa}.pub"], capture_output=True, check=True).stdout)
    keys = h.ctl("add-key", "ketoan", "--file", str(rfc4716))["account"]["keys"]
    check("khóa SSH: service ghi đúng fingerprint mà ssh-keygen báo cho khóa Ed25519, RSA và ECDSA",
          [key["fingerprint"] for key in keys] == [h.key_fingerprint(key) for key in (ed, rsa, ecdsa)]
          and added[0]["algorithm"] == "ssh-ed25519" and added[0]["comment"] == "id_ed25519@kiem-thu", str(keys))

    results_by_key = {}
    for name, key in (("Ed25519", ed), ("RSA 3072", rsa), ("ECDSA P-256", ecdsa)):
        local = h.client / f"khoa-{key.name}.txt"
        code, out = h.sftp_key_run("ketoan", key, [f'put "{VN_NAME}" "khóa {key.name}.txt"',
                                                   f'get "khóa {key.name}.txt" "{local.name}"'])
        results_by_key[name] = code == 0 and local.exists() and sha256(local) == sha256(h.client / VN_NAME)
    check("khóa SSH (OpenSSH sftp -i): đăng nhập không cần mật khẩu bằng khóa Ed25519, RSA và ECDSA; tải lên/xuống khớp SHA-256",
          all(results_by_key.values()), str(results_by_key))
    session_user = next((e["username"] for e in h.history(5) if e["path"].startswith("/khóa ")), None)
    check("khóa SSH: lượt truyền được ghi cho đúng tài khoản", session_user == "ketoan", str(session_user))

    code_other, out_other = h.sftp_key_run("kho", ed, ["pwd"])
    code_stranger, out_stranger = h.sftp_key_run("ketoan", stranger, ["pwd"])
    check("khóa SSH: khóa của tài khoản này không vào được tài khoản khác; khóa lạ bị từ chối",
          code_other != 0 and code_stranger != 0, f"{out_other} | {out_stranger}")
    code, out = h.sftp_run("ketoan", ["pwd"])
    blocked = h.ctl("snapshot")["snapshot"]["live"]["blocked"]
    check("khóa SSH: các lần thử khóa bị từ chối không làm địa chỉ bị khóa; mật khẩu vẫn đăng nhập được",
          code == 0 and not blocked, f"{out} {blocked}")

    for label, argument, expected in (
            ("khóa RSA 1024 bit", ["--file", f"{weak}.pub"], "key_too_weak"),
            ("khóa riêng dán nhầm", ["--file", str(ed)], "key_is_private"),
            ("khóa đã có", ["--file", f"{ed}.pub"], "key_exists"),
            ("chuỗi không phải khóa", ["--key", "day khong phai khoa"], "key_invalid")):
        code, error = h.ctl("add-key", "ketoan", *argument, expect_error=True)
        check(f"khóa SSH: từ chối {label} với mã lỗi {expected}", code != 0 and expected in error, error)

    if h.winscp:
        ppk = h.work / "id_ed25519.ppk"
        made = subprocess.run([h.winscp, "/ini=nul", "/keygen", str(ed), f"/output={ppk}"], capture_output=True)
        script = h.work / "winscp-key.txt"
        host_key = h.fingerprint.split(":", 1)[1]
        script.write_text("\n".join([
            "option batch abort", "option confirm off",
            f'open sftp://ketoan@{HOST}:{PORT}/ -privatekey="{ppk}" -hostkey="ssh-ed25519 255 {host_key}"',
            f'lcd "{h.client}"', 'get "/khóa id_ed25519.txt" "winscp-khoa.txt"', "exit"]) + "\n", encoding="utf-8-sig")
        proc = subprocess.run([h.winscp, "/ini=nul", f"/script={script}"], capture_output=True, timeout=120)
        local = h.client / "winscp-khoa.txt"
        check("khóa SSH (WinSCP, khóa đổi sang .ppk): đăng nhập bằng khóa và tải xuống khớp SHA-256",
              made.returncode == 0 and proc.returncode == 0 and local.exists()
              and sha256(local) == sha256(h.client / VN_NAME), proc.stdout.decode("utf-8", "replace")[-500:])
        if h.psftp:
            batch = h.work / "psftp-key.txt"
            batch.write_text("ls\n", encoding="utf-8")
            proc = subprocess.run([h.psftp, "-P", str(PORT), "-l", "ketoan", "-i", str(ppk), "-batch", "-be",
                                   "-hostkey", h.fingerprint, "-b", str(batch), HOST],
                                  cwd=h.client, capture_output=True, timeout=120)
            output = (proc.stdout + proc.stderr).decode("utf-8", "replace")
            check("khóa SSH (PuTTY psftp -i .ppk): đăng nhập bằng khóa và liệt kê được thư mục",
                  proc.returncode == 0 and "id_ed25519.txt" in output, output[-400:])
    else:
        record("khóa SSH (WinSCP, psftp)", None, "không có WinSCP để đổi khóa sang .ppk")

    # Gỡ khóa: khóa đó hết hiệu lực ngay, các khóa khác và mật khẩu không bị ảnh hưởng.
    left = h.ctl("del-key", "ketoan", h.key_fingerprint(ed))["account"]["keys"]
    code_removed, out_removed = h.sftp_key_run("ketoan", ed, ["pwd"])
    code_kept, out_kept = h.sftp_key_run("ketoan", rsa, ["pwd"])
    check("khóa SSH: gỡ một khóa thì khóa đó không đăng nhập được nữa, khóa còn lại vẫn dùng được",
          len(left) == 2 and code_removed != 0 and code_kept == 0, f"{out_removed} | {out_kept}")
    h.ctl("del-key", "ketoan", h.key_fingerprint(ecdsa))
    h.kept_key = rsa


def test_permissions_and_isolation(h):
    (h.shares["kho"] / "ton-kho.txt").write_text("hàng tồn", encoding="utf-8")
    code, out = h.sftp_run("kho", [
        "get ton-kho.txt kho-get.txt", f'put "{VN_NAME}" cam.txt', "mkdir cam-thu-muc",
        "rm ton-kho.txt", "rename ton-kho.txt doi-ten.txt", "ls -la"])
    check("Chỉ đọc: tải xuống được", (h.client / "kho-get.txt").exists(), out)
    check("Chỉ đọc: chặn tải lên, tạo thư mục, xóa, đổi tên",
          sorted(p.name for p in h.shares["kho"].iterdir()) == ["ton-kho.txt"]
          and out.count("ermission denied") >= 4, out)

    code, out = h.sftp_run("kho", [
        "cd ..", "pwd", "ls /", "get ../share-ketoan/du-lieu.bin leak1.bin",
        "get /../../share-ketoan/du-lieu.bin leak2.bin",
        f'get "/{VN_DIR}/{VN_NAME}" leak3.txt'])
    root_listing = out.split("sftp> ls /")[-1].split("sftp>")[0]
    check("hai tài khoản có thư mục riêng, không thấy tệp của nhau",
          "ton-kho.txt" in root_listing and "du-lieu.bin" not in root_listing
          and VN_DIR not in root_listing, out)
    check("không truy cập được ngoài thư mục được cấp",
          not any((h.client / name).exists() for name in ("leak1.bin", "leak2.bin", "leak3.txt"))
          and "Remote working directory: /" in out, out)

    link = h.shares["kho"] / "lien-ket"
    made = subprocess.run(["cmd", "/C", "mklink", "/J", str(link), str(h.shares["ketoan"])],
                          capture_output=True)
    if made.returncode == 0:
        code, out = h.sftp_run("kho", ["ls -la", "ls lien-ket", "get lien-ket/du-lieu.bin leak4.bin"])
        check("junction trong thư mục chia sẻ bị ẩn và bị chặn",
              "lien-ket" not in out.split("sftp> ls lien-ket")[0].split("sftp> ls -la")[-1]
              and not (h.client / "leak4.bin").exists(), out)
        subprocess.run(["cmd", "/C", "rmdir", str(link)], capture_output=True)
    else:
        record("junction trong thư mục chia sẻ bị chặn", None, "không tạo được junction")


def test_filezilla_engine(h):
    name = "FileZilla (fzsftp)"
    if not h.fzsftp:
        record(f"{name}: kết nối, liệt kê và quản lý tệp", None, "không có FileZilla")
        return
    moved = f"{VN_DIR}/FileZilla – thử/đã chuyển.txt"
    run = h.fzsftp_run("ketoan", [
        "ls", f'mkdir "{VN_DIR}/FileZilla – thử"', f'mkdir "{VN_DIR}/FileZilla – thử"',
        f'mv "{VN_DIR}/{VN_NAME}" "{moved}"', f'ls "{VN_DIR}/FileZilla – thử"',
        f'chmtime 1700000000 "{moved}"', f'mtime "{moved}"',
        f'mv "{moved}" "{VN_DIR}/{VN_NAME}"', f'rmdir "{VN_DIR}/FileZilla – thử"'])
    results = run["results"]
    check(f"{name}: bắt tay SSH và đăng nhập bằng mật khẩu; fingerprint máy khách thấy trùng với service",
          run["logged_in"] and run["fingerprint"] == h.fingerprint, str(run)[:600])
    check(f"{name}: liệt kê thư mục gốc có tên tiếng Việt",
          len(results) == 9 and results[0]["ok"] and VN_DIR in results[0]["entries"]
          and "du-lieu.bin" in results[0]["entries"], str(results[:1]))
    on_disk = h.shares["ketoan"] / VN_DIR / VN_NAME
    check(f"{name}: tạo thư mục, từ chối tạo trùng, đổi tên/di chuyển, đặt thời gian sửa đổi, xóa thư mục",
          len(results) == 9 and results[1]["ok"] and not results[2]["ok"] and results[3]["ok"]
          and "đã chuyển.txt" in results[4]["entries"] and results[5]["ok"]
          and results[6]["text"] == "1700000000" and results[7]["ok"] and results[8]["ok"]
          and on_disk.exists() and int(on_disk.stat().st_mtime) == 1700000000
          and not (h.shares["ketoan"] / VN_DIR / "FileZilla – thử").exists(), str(results[1:]))

    denied = h.fzsftp_run("kho", ["mkdir cam-fz", 'rm "ton-kho.txt"', "ls"])["results"]
    check(f"{name}: tài khoản Chỉ đọc bị chặn tạo thư mục và xóa, vẫn liệt kê được",
          len(denied) == 3 and not denied[0]["ok"] and not denied[1]["ok"] and denied[2]["ok"]
          and "ton-kho.txt" in denied[2]["entries"] and (h.shares["kho"] / "ton-kho.txt").exists(),
          str(denied))
    wrong = h.fzsftp_run("ketoan", ["ls"], password="sai-mat-khau-9")
    check(f"{name}: sai mật khẩu bị từ chối", not wrong["logged_in"] and not wrong["results"], str(wrong)[:300])


def cert_fingerprint(der):
    digest = hashlib.sha256(der).hexdigest()
    return ":".join(digest[i:i + 2] for i in range(0, len(digest), 2))


class SessionReusingFtps(ftplib.FTP_TLS):
    """Như FileZilla: mỗi kết nối dữ liệu nối lại phiên TLS của kết nối điều khiển."""

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.resumed = []

    def ntransfercmd(self, cmd, rest=None):
        conn, size = ftplib.FTP.ntransfercmd(self, cmd, rest)
        if self._prot_p:
            conn = self.context.wrap_socket(conn, server_hostname=self.host, session=self.sock.session)
            self.resumed.append(conn.session_reused)
        return conn, size


def ftp_code(call, *args):
    """Mã trả lời FTP của một lệnh ftplib: 3 chữ số đầu của lỗi, hoặc của trả lời thành công."""
    try:
        return str(call(*args))[:3]
    except ftplib.all_errors as error:
        return str(error)[:3]


def test_ftp_and_ftps(h):
    if not h.curl:
        record("FTP/FTPS: curl, WinSCP, ftp.exe và ftplib", None, "không có curl.exe")
        return
    big = h.client / "ftp-lon.bin"
    big.write_bytes(os.urandom(8 * 1024 * 1024))
    small = h.client / "ftp-nho.txt"
    small.write_text("Trường Sơn Đông, Trường Sơn Tây – qua FTP.\n", encoding="utf-8")

    # ----- Bật FTP khi máy chủ đang chạy -----
    h.ctl("settings", "--ftp", "ftp", "--ftp-port", str(FTP_PORT),
          "--ftp-passive", f"{FTP_PASSIVE[0]}-{FTP_PASSIVE[1]}")
    status = h.ctl("snapshot")["snapshot"]["status"]
    h.tls_fingerprint = status["ftp"]["certificate"]["fingerprint_sha256"]
    check("FTP: bật trong cấu hình khi máy chủ đang chạy thì cổng FTP mở ngay, SFTP không bị ảnh hưởng",
          status["ftp"]["state"] == "running" and status["ftp"]["bound_address"] == f"{HOST}:{FTP_PORT}"
          and status["listener"]["state"] == "running" and status["listener"]["port"] == PORT,
          str(status["ftp"]))

    # ----- ftplib: đăng nhập, quyền, tên tiếng Việt -----
    probe = ftplib.FTP()
    probe.connect(HOST, FTP_PORT, timeout=30)
    wrong = ftp_code(probe.login, "ketoan", "sai-mat-khau-9")
    unknown = ftp_code(probe.login, "khong-co", "x")
    probe.close()
    check("FTP (ftplib): sai mật khẩu và tài khoản không tồn tại đều bị từ chối bằng 530",
          wrong == "530" and unknown == "530", f"{wrong} {unknown}")

    ftp = h.ftplib_login("ketoan")
    _, passive_port = ftp.makepasv()
    check("FTP (ftplib): cổng dữ liệu thụ động nằm trong dải đã cấu hình",
          FTP_PASSIVE[0] <= passive_port <= FTP_PASSIVE[1], str(passive_port))
    ftp.mkd("FTP")
    ftp.cwd("FTP")
    with open(small, "rb") as handle:
        stored = ftp.storbinary(f"STOR {VN_NAME}", handle)
    received = []
    ftp.retrbinary(f"RETR {VN_NAME}", received.append)
    facts = dict(ftp.mlsd())
    check("FTP (ftplib): tải lên và tải xuống tệp tên tiếng Việt, nội dung khớp, MLSD báo đúng kích thước",
          stored.startswith("226") and b"".join(received) == small.read_bytes()
          and facts.get(VN_NAME, {}).get("size") == str(small.stat().st_size)
          and (h.shares["ketoan"] / "FTP" / VN_NAME).read_bytes() == small.read_bytes(), str(facts))
    ftp.cwd("/../..")
    escaped = ftp_code(ftp.size, "../share-kho/ton-kho.txt")
    check("FTP (ftplib): không ra được ngoài thư mục được cấp", ftp.pwd() == "/" and escaped == "550",
          f"{ftp.pwd()} {escaped}")
    ftp.rename(f"FTP/{VN_NAME}", f"FTP/đã đổi tên.txt")
    ftp.delete("FTP/đã đổi tên.txt")
    check("FTP (ftplib): đổi tên và xóa tệp", not any((h.shares["ketoan"] / "FTP").iterdir()))
    ftp.quit()

    readonly = h.ftplib_login("kho")
    denied = [ftp_code(readonly.storbinary, "STOR cam.txt", open(small, "rb")), ftp_code(readonly.mkd, "cam"),
              ftp_code(readonly.delete, "ton-kho.txt"), ftp_code(readonly.rename, "ton-kho.txt", "x.txt")]
    listing = readonly.nlst()
    readonly.quit()
    check("FTP (ftplib): tài khoản Chỉ đọc bị chặn tải lên, tạo thư mục, xóa, đổi tên; vẫn liệt kê được",
          denied == ["550"] * 4 and "ton-kho.txt" in listing
          and not (h.shares["kho"] / "cam.txt").exists(), f"{denied} {listing}")

    # ----- ftplib: FTPS tường minh -----
    secure = h.ftplib_login("ketoan", tls=True)
    seen = cert_fingerprint(secure.sock.getpeercert(binary_form=True))
    with open(big, "rb") as handle:
        secure.storbinary("STOR FTP/tls.bin", handle)
    digest = hashlib.sha256()
    secure.retrbinary("RETR FTP/tls.bin", digest.update)
    secure.quit()
    entries = [e for e in h.history(20) if e["path"] == "/FTP/tls.bin"]
    check("FTPS (ftplib): chứng chỉ máy khách nhận được trùng fingerprint mà service công bố",
          seen == h.tls_fingerprint, f"{seen} != {h.tls_fingerprint}")
    check("FTPS (ftplib): tải lên và tải xuống 8 MB qua TLS, SHA-256 khớp, lịch sử ghi giao thức ftps",
          digest.hexdigest() == sha256(big) and len(entries) == 2
          and all(e["protocol"] == "ftps" and e["status"] == "completed" for e in entries), str(entries))

    # FileZilla từ chối truyền nếu kết nối dữ liệu không nối lại được phiên TLS của kết nối
    # điều khiển, nên máy chủ phải nối lại được cho mọi kết nối dữ liệu, không chỉ kết nối đầu.
    resumed = {}
    for version in (ssl.TLSVersion.TLSv1_3, ssl.TLSVersion.TLSv1_2):
        context = ssl.create_default_context()
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE
        context.minimum_version = context.maximum_version = version
        reusing = SessionReusingFtps(context=context)
        reusing.encoding = "utf-8"
        reusing.connect(HOST, FTP_PORT, timeout=30)
        reusing.auth()
        reusing.prot_p()
        reusing.login("ketoan", PW["ketoan"])
        reusing.voidcmd("NOOP")
        for _ in range(3):
            reusing.nlst("FTP")
            with open(small, "rb") as handle:
                reusing.storbinary("STOR FTP/noi-lai.txt", handle)
            reusing.retrbinary("RETR FTP/noi-lai.txt", lambda block: None)
        reusing.delete("FTP/noi-lai.txt")
        reusing.quit()
        resumed[version.name] = reusing.resumed
    check("FTPS: mọi kết nối dữ liệu nối lại được phiên TLS của kết nối điều khiển, với TLS 1.3 và TLS 1.2 (FileZilla yêu cầu)",
          all(len(flags) == 9 and all(flags) for flags in resumed.values()), str(resumed))

    # ----- curl -----
    code_up, out_up = h.curl_run("ketoan", "-T", "ftp-lon.bin", h.ftp_url("FTP/curl.bin"))
    code_down, out_down = h.curl_run("ketoan", "-o", "ftp-ve.bin", h.ftp_url("FTP/curl.bin"))
    check("FTP (curl): tải lên và tải xuống 8 MB, SHA-256 khớp",
          code_up == 0 and code_down == 0 and sha256(h.client / "ftp-ve.bin") == sha256(big),
          f"{out_up} {out_down}")
    code_up, out_up = h.curl_run("ketoan", "-T", "ftp-lon.bin", h.ftp_url("FTP/curl-tls.bin"), tls=True)
    code_down, out_down = h.curl_run("ketoan", "-o", "ftp-ve-tls.bin", h.ftp_url("FTP/curl-tls.bin"), tls=True)
    check("FTPS (curl --ssl-reqd): tải lên và tải xuống 8 MB, SHA-256 khớp",
          code_up == 0 and code_down == 0 and sha256(h.client / "ftp-ve-tls.bin") == sha256(big),
          f"{out_up} {out_down}")
    code, names = h.curl_run("ketoan", "--ftp-port", "-", "--list-only", h.ftp_url("FTP/"))
    check("FTP (curl, chế độ chủ động PORT): máy chủ kết nối ngược về máy khách và trả danh sách",
          code == 0 and set(names.split()) >= {"curl.bin", "curl-tls.bin", "tls.bin"}, names)
    code, error = h.curl_run("ketoan", "--list-only", h.ftp_url(), password="sai-mat-khau-9")
    check("FTP (curl): sai mật khẩu bị từ chối", code != 0 and "530" in error, error)

    # ----- Mất kết nối giữa chừng rồi tiếp tục -----
    for tls in (False, True):
        label = "FTPS" if tls else "FTP"
        name = "dut-tls.bin" if tls else "dut.bin"
        target = h.shares["ketoan"] / "FTP" / name
        proc = h.curl_popen("ketoan", "--limit-rate", "2M", "-T", "ftp-lon.bin", h.ftp_url(f"FTP/{name}"), tls=tls)
        h.wait_for(lambda: (h.ftp_transfer(name) or {}).get("bytes", 0) > 600_000, timeout=30)
        kill_tree(proc)
        entry = h.ftp_entry(f"/FTP/{name}")
        check(f"{label} (curl): máy khách bị tắt giữa chừng thì lịch sử ghi Bị ngắt, tên đích chưa được công bố",
              entry.get("status") == "interrupted" and entry.get("reason_code") == "connection_lost"
              and 0 < entry.get("bytes", 0) < big.stat().st_size and not target.exists(), str(entry))
        code, out = h.curl_run("ketoan", "-C", "-", "-T", "ftp-lon.bin", h.ftp_url(f"FTP/{name}"), tls=tls)
        resumed = h.ftp_entry(f"/FTP/{name}", lambda e: e["status"] == "completed")
        check(f"{label} (curl -C -): tiếp tục tải lên chỉ gửi phần còn thiếu, tệp cuối khớp SHA-256",
              code == 0 and target.exists() and sha256(target) == sha256(big)
              and resumed.get("start_offset", 0) == entry.get("bytes")
              and resumed.get("bytes", 0) == big.stat().st_size - entry.get("bytes", 0), f"{out} {resumed}")

    partial = h.client / "ftp-ve-do.bin"
    proc = h.curl_popen("ketoan", "--limit-rate", "2M", "-o", str(partial), h.ftp_url("FTP/curl.bin"))
    h.wait_for(lambda: partial.exists() and partial.stat().st_size > 600_000, timeout=30)
    kill_tree(proc)
    have = partial.stat().st_size
    code, out = h.curl_run("ketoan", "-C", "-", "-o", str(partial), h.ftp_url("FTP/curl.bin"))
    resumed = h.ftp_entry("/FTP/curl.bin", lambda e: e["direction"] == "download" and e["start_offset"] > 0)
    check("FTP (curl -C -): tiếp tục tải xuống từ vị trí đã có (REST), tệp cuối khớp SHA-256",
          code == 0 and 0 < have < big.stat().st_size and sha256(partial) == sha256(big)
          and resumed.get("start_offset") == have and resumed.get("status") == "completed", f"{out} {resumed}")

    # ----- WinSCP -----
    if h.winscp:
        login = f"ketoan:{PW['ketoan']}@{HOST}:{FTP_PORT}"
        commands = ['cd FTP', 'put ftp-lon.bin winscp.bin', 'get winscp.bin ftp-winscp.bin',
                    f'put ftp-nho.txt "{VN_NAME}"', 'mkdir "Thư mục WinSCP"',
                    f'mv "{VN_NAME}" "Thư mục WinSCP/đã chuyển.txt"', 'ls "Thư mục WinSCP"']
        code, out = h.winscp_ftp(f"ftp://{login}/", commands)
        moved = h.shares["ketoan"] / "FTP" / "Thư mục WinSCP" / "đã chuyển.txt"
        check("FTP (WinSCP): tải lên, tải xuống, tạo thư mục và di chuyển tệp tên tiếng Việt",
              code == 0 and sha256(h.client / "ftp-winscp.bin") == sha256(big)
              and moved.exists() and moved.read_bytes() == small.read_bytes(), out[-600:])
        code, out = h.winscp_ftp(f'ftpes://{login}/ -certificate="{h.tls_fingerprint}"',
                                 ['cd FTP', 'put ftp-lon.bin winscp-tls.bin', 'get winscp-tls.bin ftp-winscp-tls.bin'])
        check("FTPS (WinSCP ftpes://): kết nối khi ghim đúng fingerprint chứng chỉ, truyền 8 MB khớp SHA-256",
              code == 0 and sha256(h.client / "ftp-winscp-tls.bin") == sha256(big), out[-600:])
        forged = ":".join(["00"] * 32)
        code, out = h.winscp_ftp(f'ftpes://{login}/ -certificate="{forged}"', ['ls'])
        check("FTPS (WinSCP): fingerprint chứng chỉ không khớp thì máy khách từ chối kết nối", code != 0, out[-300:])
    else:
        record("FTP/FTPS (WinSCP)", None, "không có WinSCP")

    # ----- ftp.exe của Windows: chỉ có chế độ chủ động, không mã hóa -----
    if h.ftp_exe:
        script = h.work / "ftp-exe.txt"
        script.write_text("\n".join([f"open {HOST} {FTP_PORT}", f"user ketoan {PW['ketoan']}", "binary",
                                     "cd FTP", "put ftp-lon.bin ftpexe.bin", "get ftpexe.bin ftp-ftpexe.bin",
                                     "bye"]) + "\n", encoding="ascii")
        proc = subprocess.run([h.ftp_exe, "-n", "-i", f"-s:{script}"], cwd=h.client, capture_output=True, timeout=120)
        out = proc.stdout.decode("utf-8", "replace")
        local = h.client / "ftp-ftpexe.bin"
        check("FTP (ftp.exe của Windows, chế độ chủ động): tải lên và tải xuống 8 MB, SHA-256 khớp",
              local.exists() and sha256(local) == sha256(big)
              and sha256(h.shares["ketoan"] / "FTP" / "ftpexe.bin") == sha256(big), out[-500:])
    else:
        record("FTP (ftp.exe)", None, "không có ftp.exe")

    # ----- Hai kiểu dừng máy chủ khi đang truyền qua FTP -----
    proc = h.curl_popen("ketoan", "--limit-rate", "2M", "-o", "ftp-doi.bin", h.ftp_url("FTP/curl.bin"))
    h.wait_for(lambda: h.ftp_transfer("curl.bin"), timeout=30)
    h.ctl("stop")
    state = h.listener()
    try:
        socket.create_connection((HOST, FTP_PORT), timeout=3).close()
        refused = False
    except OSError:
        refused = True
    check("dừng kiểu đợi (FTP): cổng FTP đóng ngay với kết nối mới, tệp đang truyền được tính là đang đợi",
          state["state"] == "draining" and state["draining_transfers"] == 1 and refused
          and h.ftp_status()["state"] == "stopped", f"{state} refused={refused}")
    proc.wait(120)
    stopped = h.wait_for(lambda: h.listener()["state"] == "stopped", timeout=30)
    check("dừng kiểu đợi (FTP): tệp đang tải xuống hoàn tất rồi máy chủ mới tắt",
          bool(stopped) and proc.returncode == 0 and sha256(h.client / "ftp-doi.bin") == sha256(big),
          f"{h.listener()} curl={proc.returncode}")
    h.ctl("start")
    check("bật lại máy chủ: cổng FTP mở lại cùng SFTP", h.ftp_status()["state"] == "running", str(h.ftp_status()))

    proc = h.curl_popen("ketoan", "--limit-rate", "2M", "-T", "ftp-lon.bin", h.ftp_url("FTP/dung-ngay.bin"))
    h.wait_for(lambda: (h.ftp_transfer("dung-ngay.bin") or {}).get("bytes", 0) > 600_000, timeout=30)
    h.ctl("stop", "--now")
    proc.wait(30)
    entry = h.ftp_entry("/FTP/dung-ngay.bin")
    target = h.shares["ketoan"] / "FTP" / "dung-ngay.bin"
    check("dừng ngay (FTP): phiên bị ngắt, lịch sử ghi lý do máy chủ dừng, tên đích chưa được công bố",
          h.listener()["state"] == "stopped" and not h.live()["sessions"] and proc.returncode != 0
          and entry.get("status") == "interrupted" and entry.get("reason_code") == "server_stopped"
          and not target.exists(), str(entry))
    h.ctl("start")
    code, out = h.curl_run("ketoan", "-C", "-", "-T", "ftp-lon.bin", h.ftp_url("FTP/dung-ngay.bin"))
    check("dừng ngay (FTP): bật lại máy chủ rồi tiếp tục tải lên được, tệp cuối khớp SHA-256",
          code == 0 and target.exists() and sha256(target) == sha256(big), out)

    # ----- Cổng FTP bị chiếm -----
    blocker = socket.socket()
    blocker.bind((HOST, 0))
    blocker.listen(1)
    code, error = h.ctl("settings", "--ftp-port", str(blocker.getsockname()[1]), expect_error=True)
    blocker.close()
    check("cổng FTP bị chiếm: báo đúng lỗi, không lưu, cổng FTP cũ vẫn chạy",
          code != 0 and "port_in_use" in error and h.ftp_status()["port"] == FTP_PORT
          and h.ftp_status()["state"] == "running", error)

    # ----- Bắt buộc TLS -----
    h.ctl("settings", "--ftp", "ftps")
    plain = ftplib.FTP()
    plain.connect(HOST, FTP_PORT, timeout=30)
    refused_plain = ftp_code(plain.login, "ketoan", PW["ketoan"])
    plain.close()
    code_plain, out_plain = h.curl_run("ketoan", "--list-only", h.ftp_url("FTP/"))
    secure = h.ftplib_login("ketoan", tls=True)
    clear_data = ftp_code(secure.prot_c)
    names = secure.nlst("FTP")
    secure.quit()
    check("chế độ bắt buộc TLS: đăng nhập FTP không mã hóa bị từ chối (ftplib và curl)",
          refused_plain == "530" and code_plain != 0, f"{refused_plain} curl={code_plain} {out_plain}")
    check("chế độ bắt buộc TLS: FTPS vẫn hoạt động, kết nối dữ liệu không mã hóa (PROT C) bị từ chối",
          clear_data == "534" and any(name.endswith("curl.bin") for name in names), f"{clear_data} {names}")
    h.ctl("settings", "--ftp", "ftp")

    protocols = {e["protocol"] for e in h.history(200)}
    check("lịch sử truyền ghi đủ ba giao thức sftp, ftp và ftps", protocols >= {"sftp", "ftp", "ftps"}, str(protocols))
    leftovers = [p.name for p in (h.shares["ketoan"] / "FTP").iterdir() if p.name.startswith(".~fyle-")]
    check("sau các lượt tiếp tục, không còn tệp tạm tải dở nào của FTP", not leftovers, str(leftovers))


def folder_bytes(root):
    return sum(os.path.getsize(os.path.join(folder, name)) for folder, _, names in os.walk(root) for name in names)


def test_account_limits(h):
    MB = 1024 * 1024
    pending_before = h.live()["pending_uploads"]
    make_file(h.shares["ketoan"] / "gioi-han.bin", 2 * MB)
    make_file(h.client / "gh-len.bin", 2 * MB)
    expected = sha256(h.shares["ketoan"] / "gioi-han.bin")

    # ----- Giới hạn tốc độ: 512 KB/giây mỗi chiều -----
    h.ctl("set-account", "ketoan", "--max-download", "512", "--max-upload", "512")
    started = time.time()
    code, out = h.sftp_run("ketoan", ["get gioi-han.bin gh-sftp.bin"])
    took = time.time() - started
    check("giới hạn tốc độ (OpenSSH): tải xuống 2 MB ở 512 KB/giây mất khoảng 4 giây, tệp nguyên vẹn",
          code == 0 and 3.0 <= took <= 14 and sha256(h.client / "gh-sftp.bin") == expected, f"{took:.1f}s {out}")
    if h.curl:
        started = time.time()
        code, out = h.curl_run("ketoan", "-o", "gh-ftp.bin", h.ftp_url("gioi-han.bin"))
        took_down = time.time() - started
        started = time.time()
        code_up, out_up = h.curl_run("ketoan", "-T", "gh-len.bin", h.ftp_url("gh-len.bin"), tls=True)
        took_up = time.time() - started
        check("giới hạn tốc độ (curl FTP/FTPS): tải xuống và tải lên 2 MB ở 512 KB/giây đều mất hơn 2,5 giây, tệp nguyên vẹn",
              code == 0 and code_up == 0 and 2.5 <= took_down <= 14 and 2.5 <= took_up <= 14
              and sha256(h.client / "gh-ftp.bin") == expected
              and sha256(h.shares["ketoan"] / "gh-len.bin") == sha256(h.client / "gh-len.bin"),
              f"xuống {took_down:.1f}s, lên {took_up:.1f}s {out} {out_up}")
        # Giới hạn tính gộp theo tài khoản: hai phiên cùng tải thì chia nhau 512 KB/giây.
        started = time.time()
        pair = [h.curl_popen("ketoan", "-o", f"gh-doi-{index}.bin", h.ftp_url("gioi-han.bin")) for index in (1, 2)]
        codes = [proc.wait(60) for proc in pair]
        took = time.time() - started
        check("giới hạn tốc độ: hai phiên cùng tài khoản dùng chung một giới hạn (4 MB mất hơn 5,5 giây)",
              codes == [0, 0] and 5.5 <= took <= 25
              and all(sha256(h.client / f"gh-doi-{index}.bin") == expected for index in (1, 2)), f"{took:.1f}s {codes}")
    h.ctl("set-account", "ketoan", "--max-download", "0", "--max-upload", "0")
    started = time.time()
    code, out = h.sftp_run("ketoan", ["get gioi-han.bin gh-nhanh.bin"])
    took = time.time() - started
    check("bỏ giới hạn tốc độ: lượt tải kế tiếp chạy hết tốc lực", code == 0 and took < 2.5, f"{took:.1f}s")

    # ----- Hạn mức dung lượng: còn trống từ 3 tới 4 MB -----
    used = folder_bytes(h.shares["ketoan"])
    quota_mb = used // MB + 4
    view = h.ctl("set-account", "ketoan", "--quota", str(quota_mb))["account"]
    check("hạn mức: service đo đúng dung lượng thư mục ngay khi đặt hạn mức",
          view["limits"]["quota_bytes"] == quota_mb * MB and view["quota_used_bytes"] == used, str(view))
    code, out = h.sftp_run("ketoan", ["put gh-len.bin hm-vua.bin"])
    check("hạn mức: tệp 2 MB còn vừa hạn mức thì tải lên được", code == 0 and (h.shares["ketoan"] / "hm-vua.bin").exists(), out)
    code, out = h.sftp_run("ketoan", ["put du-lieu.bin hm-qua.bin"])
    entry = h.ftp_entry("/hm-qua.bin")
    # sftp nhận lệnh qua stdin nên thoát với mã 0 kể cả khi lệnh put thất bại.
    check("hạn mức (OpenSSH): tệp 8 MB vượt hạn mức bị dừng giữa chừng, lịch sử ghi Thất bại kèm lý do, tên đích không được công bố",
          ("Failure" in out or code != 0) and entry.get("status") == "failed" and entry.get("reason_code") == "quota_exceeded"
          and 0 < entry.get("bytes", 0) <= 2 * MB and not (h.shares["ketoan"] / "hm-qua.bin").exists(), f"{entry} {out}")
    if h.curl:
        code, out = h.curl_run("ketoan", "-T", "du-lieu.bin", h.ftp_url("hm-qua-ftp.bin"))
        # Còn trống dưới 32 KB: máy chủ từ chối ngay khi mở tệp (552), hoặc nhận được vài KB rồi
        # dừng; khi đó curl có thể chỉ thấy kết nối dữ liệu bị đóng.
        entry = next((e for e in h.history(10) if e["path"] == "/hm-qua-ftp.bin"), {})
        check("hạn mức (curl FTP): thư mục đã gần chạm hạn mức thì lượt tải lên mới bị từ chối, tên đích không được công bố",
              code != 0 and ("552" in out or entry.get("reason_code") == "quota_exceeded")
              and not (h.shares["ketoan"] / "hm-qua-ftp.bin").exists(), f"{out} {entry}")
    code, out = h.sftp_run("ketoan", ["get gioi-han.bin hm-doc.bin", "rm hm-vua.bin", "rm hm-qua.bin", "rm hm-qua-ftp.bin"])
    time.sleep(0.5)
    code_after, out_after = h.sftp_run("ketoan", ["put gh-len.bin hm-sau-khi-xoa.bin"])
    check("hạn mức: đọc và xóa vẫn được; xóa bớt thì tải lên lại được",
          sha256(h.client / "hm-doc.bin") == expected and code_after == 0
          and (h.shares["ketoan"] / "hm-sau-khi-xoa.bin").exists(), f"{out} {out_after}")
    h.ctl("set-account", "ketoan", "--quota", "0")
    check("hạn mức: sau khi dọn, không còn bản tải dở nào sót lại", h.live()["pending_uploads"] == pending_before,
          str(h.live()["pending_uploads"]))

    # ----- Địa chỉ được phép -----
    h.ctl("set-account", "kho", "--allow-ip", "10.0.0.0/8")
    code, out = h.sftp_run("kho", ["pwd"])
    probe = ftplib.FTP()
    probe.connect(HOST, FTP_PORT, timeout=30)
    refused_ftp = ftp_code(probe.login, "kho", PW["kho"])
    probe.close()
    check("địa chỉ được phép: mật khẩu đúng nhưng từ địa chỉ ngoài danh sách thì bị từ chối (SFTP và FTP)",
          code != 0 and refused_ftp == "530", f"{out} {refused_ftp}")
    view = h.ctl("set-account", "kho", "--allow-ip", f"10.0.0.0/8, {HOST}")["account"]
    code, out = h.sftp_run("kho", ["pwd"])
    check("địa chỉ được phép: thêm địa chỉ của máy khách vào danh sách thì đăng nhập được",
          code == 0 and view["limits"]["allowed_ips"] == f"10.0.0.0/8, {HOST}", f"{view['limits']} {out}")
    code, error = h.ctl("set-account", "kho", "--allow-ip", "van-phong", expect_error=True)
    check("địa chỉ được phép: mục không phải địa chỉ IP hay dải CIDR bị từ chối", code != 0 and "limits_invalid" in error, error)
    h.ctl("set-account", "kho", "--allow-ip", "any")

    # ----- Hạn dùng -----
    make_file(h.shares["kho"] / "het-han.bin", 4 * MB)
    proc = h.sftp_popen("kho", ["get het-han.bin kho-het-han.bin"], limit_kbit=2000)
    h.wait_for(lambda: h.ftp_transfer("het-han.bin"), timeout=20)
    h.ctl("set-account", "kho", "--expires-in", "2s")
    cut = h.wait_for(lambda: not h.live()["sessions"], timeout=20)
    proc.wait(30)
    entry = h.ftp_entry("/het-han.bin")
    code, out = h.sftp_run("kho", ["pwd"])
    check("hạn dùng: tới hạn thì phiên đang mở bị ngắt, lịch sử ghi lý do hết hạn, và tài khoản không đăng nhập lại được",
          bool(cut) and entry.get("status") == "interrupted" and entry.get("reason_code") == "account_expired"
          and code != 0, f"{entry} {out}")
    h.ctl("set-account", "kho", "--expires-in", "never")
    code, out = h.sftp_run("kho", ["pwd"])
    check("hạn dùng: bỏ hạn dùng thì đăng nhập lại được", code == 0, out)

    # ----- Tài khoản khách -----
    code, error = h.ctl("add-guest", "--folder", str(h.shares["kho"]), "--expires-in", "30s", expect_error=True)
    check("tài khoản khách: thời hạn ngắn hơn một phút bị từ chối", code != 0 and "guest_duration_invalid" in error, error)
    guest = h.ctl("add-guest", "--folder", str(h.shares["kho"]), "--expires-in", "2h")
    name, password = guest["account"]["username"], guest["password"]
    PW[name] = password
    code, out = h.sftp_run(name, ["ls", "put gh-len.bin khach.bin"])
    check("tài khoản khách (ctl add-guest): đăng nhập được bằng tên và mật khẩu ngẫu nhiên do service sinh, chỉ được đọc",
          guest["account"]["guest"] and name.startswith("khach-") and len(password) == 12 and "ton-kho.txt" in out
          and not (h.shares["kho"] / "khach.bin").exists(), f"{guest['account']} {out}")
    h.ctl("set-account", name, "--expires-in", "2s")
    time.sleep(3)
    code, out = h.sftp_run(name, ["pwd"])
    check("tài khoản khách: hết thời hạn thì không đăng nhập được nữa", code != 0, out)
    h.ctl("del-account", name)


def test_upload_hooks(h):
    received = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
            received.append((self.path, json.loads(body)))
            self.send_response(204)
            self.end_headers()

        def log_message(self, *args):
            pass

    web = http.server.HTTPServer((HOST, 0), Handler)
    threading.Thread(target=web.serve_forever, daemon=True).start()
    log = h.work / "hook-log.txt"
    script = h.work / "sau khi tải.ps1"
    script.write_text(
        f"Add-Content -LiteralPath '{log}' -Encoding UTF8 -Value "
        '"$env:FYLE_EVENT|$env:FYLE_FILE|$env:FYLE_PATH|$env:FYLE_USERNAME|$env:FYLE_PROTOCOL|$env:FYLE_BYTES"\n',
        encoding="utf-8-sig")
    command = f'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{script}"'

    def log_lines():
        # PowerShell giữ tệp trong lúc ghi thêm dòng: lần đọc trúng lúc đó được thử lại sau.
        try:
            return log.read_text("utf-8-sig").splitlines()
        except OSError:
            return []

    def remove_log():
        try:
            log.unlink(missing_ok=True)
            return True
        except OSError:
            return False
    address = f"http://{HOST}:{web.server_port}"

    tried = h.ctl("raw", json.dumps({"type": "test_hook", "command": command, "url": f"{address}/thu"}))
    check("hành động sau tải lên: chạy thử báo kết quả của cả chương trình lẫn webhook, với một tệp mẫu",
          tried["command"]["ok"] and tried["webhook"]["ok"] and received and received[0][0] == "/thu"
          and any("thu-nghiem.txt" in line for line in log_lines()), str(tried))
    code, error = h.ctl("settings", "--hook-url", "ftp://may-chu/hook", expect_error=True)
    check("hành động sau tải lên: địa chỉ webhook không phải http(s) bị từ chối", code != 0 and "settings_invalid" in error, error)

    h.ctl("settings", "--hook-command", command, "--hook-url", f"{address}/hook")
    received.clear()
    h.wait_for(remove_log, timeout=10)
    # Tên tệp chứa các ký tự mà cmd.exe sẽ hiểu là lệnh nếu bị ghép vào dòng lệnh.
    hostile = "hook & echo HACKED (1) %TEMP%.txt"
    size = (h.client / VN_NAME).stat().st_size
    h.sftp_run("ketoan", [f'put "{VN_NAME}" "{hostile}"', "get gioi-han.bin hook-tai-xuong.bin"])
    expected = [f"upload_completed|{h.shares['ketoan'] / hostile}|/{hostile}|ketoan|sftp|{size}"]
    if h.winscp:
        # WinSCP tải tệp lớn bằng tên tạm .filepart rồi đổi sang tên cuối.
        h.winscp_run("ketoan", ['put "du-lieu.bin" "/hook-winscp.bin"'])
        expected.append(f"upload_completed|{h.shares['ketoan'] / 'hook-winscp.bin'}|/hook-winscp.bin|ketoan|sftp|{8 * 1024 * 1024}")
    if h.curl:
        h.curl_run("ketoan", "-T", "gh-len.bin", h.ftp_url("hook-ftp.bin"))
        expected.append(f"upload_completed|{h.shares['ketoan'] / 'hook-ftp.bin'}|/hook-ftp.bin|ketoan|ftp|{2 * 1024 * 1024}")
    lines = h.wait_for(lambda: len(log_lines()) >= len(expected) and log_lines(), timeout=60) or []
    check("hành động sau tải lên: chương trình chạy một lần cho mỗi tệp tải lên xong (không chạy cho tải xuống), nhận đúng tệp, "
          "tên cuối sau khi máy khách đổi tên, tài khoản, giao thức và dung lượng qua biến môi trường",
          lines == expected, f"{lines} != {expected}")
    check("hành động sau tải lên: tên tệp chứa ký tự đặc biệt của dòng lệnh không chèn được lệnh nào",
          not any("HACKED" in name for name in os.listdir(h.shares["ketoan"]) if name != hostile)
          and not (h.work / "HACKED").exists(), str(os.listdir(h.shares["ketoan"])))
    posted = h.wait_for(lambda: len(received) >= len(expected) and list(received), timeout=30) or []
    check("hành động sau tải lên: webhook nhận một yêu cầu POST JSON cho mỗi tệp tải lên xong",
          [(path, body["file"], body["path"], body["username"], body["bytes"]) for path, body in posted]
          == [("/hook", line.split("|")[1], line.split("|")[2], "ketoan", int(line.split("|")[5])) for line in expected],
          str(posted))

    h.ctl("settings", "--hook-command", "", "--hook-url", "")
    web.shutdown()
    received.clear()
    h.sftp_run("ketoan", [f'put "{VN_NAME}" "hook-da-tat.txt"'])
    time.sleep(3)
    check("hành động sau tải lên: tắt trong cấu hình thì không chạy nữa",
          not received and len(log_lines()) == len(expected))


def test_extra_folders(h):
    archive, inbox = h.work / "Lưu trữ chung", h.work / "Hộp thư đến"
    archive.mkdir()
    inbox.mkdir()
    (archive / "quy định.txt").write_text("Quy định lưu trữ\n", encoding="utf-8")
    make_file(h.client / "tm-len.bin", 300_000)
    expected = sha256(h.client / "tm-len.bin")

    code, error = h.ctl("add-mount", "ketoan", "--name", "a/b", "--folder", str(inbox), expect_error=True)
    check("thư mục bổ sung: tên chứa dấu / bị từ chối", code != 0 and "mount_name_invalid" in error, error)
    code, error = h.ctl("add-mount", "ketoan", "--name", "Không có", "--folder", str(h.work / "không tồn tại"), expect_error=True)
    check("thư mục bổ sung: thư mục không tồn tại bị từ chối", code != 0 and "folder_not_found" in error, error)
    h.ctl("add-mount", "ketoan", "--name", "Lưu trữ", "--folder", str(archive))
    view = h.ctl("add-mount", "ketoan", "--name", "Hộp thư", "--folder", str(inbox), "--access", "rw")["account"]
    check("thư mục bổ sung (ctl add-mount): tài khoản có thêm hai thư mục, mỗi thư mục một quyền riêng",
          [(m["name"], m["access"]) for m in view["mounts"]] == [("Hộp thư", "read_write"), ("Lưu trữ", "read_only")],
          str(view["mounts"]))

    code, out = h.sftp_run("ketoan", ["ls -1", 'get "Lưu trữ/quy định.txt" qd.txt',
                                      f'put "{VN_NAME}" "Hộp thư/{VN_NAME}"',
                                      f'put "{VN_NAME}" "Lưu trữ/khong-duoc.txt"', 'ls -1 "Hộp thư"'])
    check("thư mục bổ sung (OpenSSH): hai thư mục hiện ở /, tải xuống được từ thư mục chỉ đọc, tải lên được vào thư mục đọc/ghi "
          "và tệp nằm đúng trong thư mục Windows của nó",
          "Hộp thư" in out and "Lưu trữ" in out
          and (h.client / "qd.txt").read_text("utf-8") == "Quy định lưu trữ\n"
          and sha256(inbox / VN_NAME) == sha256(h.client / VN_NAME)
          and not (h.shares["ketoan"] / "Hộp thư").exists(), out)
    check("thư mục bổ sung (OpenSSH): tải lên vào thư mục chỉ đọc bị từ chối",
          "Permission denied" in out and not (archive / "khong-duoc.txt").exists(), out)
    entry = h.ftp_entry(f"/Hộp thư/{VN_NAME}")
    check("thư mục bổ sung: lịch sử ghi đường dẫn máy khách thấy và đường dẫn Windows thật",
          entry.get("status") == "completed" and entry.get("real_path") == str(inbox / VN_NAME), str(entry))

    if h.winscp:
        # WinSCP tải tệp lớn bằng tên tạm .filepart rồi đổi tên, ngay trong thư mục bổ sung.
        code, out = h.winscp_run("ketoan", ['put "du-lieu.bin" "/Hộp thư/winscp.bin"',
                                            'get "/Lưu trữ/quy định.txt" "qd-winscp.txt"'])
        check("thư mục bổ sung (WinSCP): tải lên 8 MB và tải xuống qua thư mục bổ sung",
              code == 0 and sha256(inbox / "winscp.bin") == sha256(h.client / "du-lieu.bin")
              and (h.client / "qd-winscp.txt").exists(), out[-400:])
    if h.psftp:
        code, out = h.psftp_run("ketoan", ['cd "Hộp thư"', "put tm-len.bin psftp.bin", "ls"])
        check("thư mục bổ sung (PuTTY psftp): cd vào thư mục bổ sung rồi tải lên",
              code == 0 and sha256(inbox / "psftp.bin") == expected, out[-400:])
    if h.curl:
        code, listing = h.curl_run("ketoan", "-l", h.ftp_url(""))
        code_up, out_up = h.curl_run("ketoan", "-T", "tm-len.bin", h.ftp_url("Hộp thư/curl.bin"), tls=True)
        code_down, _ = h.curl_run("ketoan", "-o", "qd-curl.txt", h.ftp_url("Lưu trữ/quy định.txt"))
        code_ro, out_ro = h.curl_run("ketoan", "-T", "tm-len.bin", h.ftp_url("Lưu trữ/curl.bin"))
        check("thư mục bổ sung (curl FTP/FTPS): liệt kê /, tải lên vào thư mục đọc/ghi, tải xuống từ thư mục chỉ đọc",
              code == 0 and "Hộp thư" in listing and "Lưu trữ" in listing and code_up == 0
              and sha256(inbox / "curl.bin") == expected and code_down == 0
              and (h.client / "qd-curl.txt").read_text("utf-8") == "Quy định lưu trữ\n", f"{listing} {out_up}")
        check("thư mục bổ sung (curl FTP): tải lên vào thư mục chỉ đọc bị từ chối bằng mã 550",
              code_ro != 0 and "550" in out_ro and not (archive / "curl.bin").exists(), out_ro)

    h.ctl("del-mount", "ketoan", "Lưu trữ")
    view = h.ctl("del-mount", "ketoan", "hộp THƯ")["account"]
    code, out = h.sftp_run("ketoan", ["ls -1"])
    check("thư mục bổ sung (ctl del-mount): gỡ xong thì thư mục biến mất khỏi /, tệp trên đĩa vẫn còn",
          view["mounts"] == [] and "Hộp thư" not in out and "Lưu trữ" not in out
          and (inbox / VN_NAME).exists() and (archive / "quy định.txt").exists(), out)


def test_backup_restore_and_traffic(h):
    def accounts():
        return {a["username"]: a for a in h.ctl("snapshot")["snapshot"]["accounts"]}

    # ----- Thống kê lưu lượng lấy từ lịch sử của các nhóm kiểm thử trước -----
    traffic = h.ctl("traffic", "--days", "7")["traffic"]
    history = [e for e in h.history(500) if e["status"] != "active"]
    by_user = {entry["username"]: entry for entry in traffic["accounts"]}
    expected_up = sum(e["bytes"] for e in history if e["direction"] == "upload" and e["username"] == "ketoan")
    expected_down = sum(e["bytes"] for e in history if e["direction"] == "download" and e["username"] == "ketoan")
    check("thống kê (ctl traffic): 7 ngày, mỗi ngày một mục; lưu lượng của hôm nay và của từng tài khoản khớp với lịch sử",
          len(traffic["days"]) == 7 and traffic["days"][-1]["transfers"] > 0
          and sum(day["transfers"] for day in traffic["days"]) == len(history)
          and by_user["ketoan"]["upload_bytes"] == expected_up and by_user["ketoan"]["download_bytes"] == expected_down,
          f"{traffic['days'][-1]} {by_user.get('ketoan')} != {expected_up}/{expected_down} ({len(history)} lượt)")

    # ----- Sao lưu -----
    key = h.make_key("id_sao_luu", "-t", "ed25519")
    h.ctl("add-key", "ketoan", "--file", f"{key}.pub")
    h.ctl("set-account", "kho", "--max-download", "2048", "--allow-ip", "127.0.0.0/8, 192.168.0.0/16")
    extra = h.work / "Dùng chung"
    extra.mkdir()
    h.ctl("add-mount", "kho", "--name", "Dùng chung", "--folder", str(extra), "--access", "rw")
    before = accounts()
    backup_file = h.work / "sao lưu.json"
    written = h.ctl("backup", "--out", str(backup_file))
    text = backup_file.read_text("utf-8")
    backup = json.loads(text)
    check("sao lưu (ctl backup): tệp JSON có cài đặt, thư mục và mọi tài khoản; mật khẩu chỉ ở dạng băm",
          written["accounts"] == len(before) and backup["format"] == "fyleserver-backup"
          and sorted(a["username"] for a in backup["accounts"]) == sorted(before)
          and all(a["password_hash"].startswith("$argon2id$") for a in backup["accounts"])
          and not any(password in text for password in PW.values())
          and backup["settings"]["port"] == PORT, str(written))

    # ----- Đổi cấu hình rồi khôi phục -----
    h.ctl("del-account", "kho")
    h.ctl("add-account", "tam-thoi", "--folder", str(h.shares["ketoan"]), "--access", "rw", "--password", "MatKhau-Tam-Thoi-1")
    h.ctl("passwd", "ketoan", "--password", "MatKhau-Da-Doi-9")
    broken = h.work / "hỏng.json"
    broken.write_text(json.dumps({**backup, "accounts": [{**backup["accounts"][0], "password_hash": "mat-khau-tho"}]}), "utf-8")
    code, error = h.ctl("restore", "--file", str(broken), expect_error=True)
    check("khôi phục: tệp có nội dung không hợp lệ bị từ chối toàn bộ, cấu hình hiện tại không đổi",
          code != 0 and "backup_invalid" in error and "tam-thoi" in accounts() and "kho" not in accounts(), error)

    proc = h.sftp_popen("tam-thoi", ["get gioi-han.bin kp-dang-tai.bin"], limit_kbit=800, password="MatKhau-Tam-Thoi-1")
    h.wait_for(lambda: h.ftp_transfer("gioi-han.bin"), timeout=20)
    restored = h.ctl("restore", "--file", str(backup_file))
    proc.wait(30)
    after = accounts()

    def essentials(account):
        return (account["enabled"], account["access"], account["folder_path"], account["limits"],
                [k["fingerprint"] for k in account["keys"]],
                [(m["name"], m["folder_path"], m["access"]) for m in account["mounts"]])

    check("khôi phục (ctl restore): tài khoản, quyền, giới hạn, khóa SSH và thư mục bổ sung trở lại đúng như lúc sao lưu; phiên đang mở bị ngắt",
          restored["accounts"] == len(before) and restored["settings_applied"] and restored["disconnected_sessions"] == 1
          and sorted(after) == sorted(before) and all(essentials(after[name]) == essentials(before[name]) for name in before),
          f"{restored} {sorted(after)}")
    code_pw, out_pw = h.sftp_run("ketoan", ["pwd"])
    code_key, out_key = h.sftp_key_run("ketoan", key, ["pwd"])
    code_gone, _ = h.sftp_run("tam-thoi", ["pwd"], password="MatKhau-Tam-Thoi-1")
    code_mount, out_mount = h.sftp_run("kho", ["ls -1"])
    check("khôi phục: mật khẩu cũ và khóa SSH cũ đăng nhập được, tài khoản thêm sau khi sao lưu không còn, thư mục bổ sung hiện lại",
          code_pw == 0 and code_key == 0 and code_gone != 0 and "Dùng chung" in out_mount,
          f"{out_pw} {out_key} {out_mount}")
    h.ctl("del-mount", "kho", "Dùng chung")
    h.ctl("set-account", "kho", "--max-download", "0", "--allow-ip", "any")


def find_openssl():
    candidates = [shutil.which("openssl"), r"C:\Program Files\Git\usr\bin\openssl.exe",
                  r"C:\Program Files\Git\mingw64\bin\openssl.exe"]
    return next((c for c in candidates if c and os.path.exists(c)), None)


def issue_certificate(h, openssl, name):
    """Tạo một CA thử nghiệm rồi cấp chứng chỉ máy chủ cho `name` và 127.0.0.1. Trả (CA, chuỗi, khóa)."""
    # Cấu hình tối thiểu của riêng lượt chạy: không phụ thuộc OPENSSL_CONF của máy.
    config = h.work / "openssl.cnf"
    config.write_text("[req]\ndistinguished_name = dn\n[dn]\n", "ascii")
    env = {**os.environ, "OPENSSL_CONF": str(config)}

    def run(*args):
        subprocess.run([openssl, *args], cwd=h.work, env=env, check=True, capture_output=True)
    ec = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"]
    run("req", "-x509", *ec, "-keyout", "ca.key", "-out", "ca.crt", "-subj", "/CN=FyleServer Test CA", "-days", "30")
    run("req", *ec, "-keyout", "srv.key", "-out", "srv.csr", "-subj", f"/CN={name}")
    (h.work / "san.ext").write_text(f"subjectAltName=DNS:{name},IP:127.0.0.1\n", "ascii")
    run("x509", "-req", "-in", "srv.csr", "-CA", "ca.crt", "-CAkey", "ca.key", "-CAcreateserial",
        "-out", "srv.crt", "-days", "30", "-extfile", "san.ext")
    chain = h.work / "fullchain.pem"
    chain.write_text((h.work / "srv.crt").read_text("ascii") + (h.work / "ca.crt").read_text("ascii"), "ascii")
    # Thêm một chứng chỉ RSA 2048 bit cùng CA: nhiều CA vẫn cấp khóa RSA, và `genrsa` ghi khóa
    # theo định dạng khác với khóa EC ở trên.
    run("genrsa", "-out", "rsa.key", "2048")
    run("req", "-new", "-key", "rsa.key", "-out", "rsa.csr", "-subj", f"/CN={name}")
    run("x509", "-req", "-in", "rsa.csr", "-CA", "ca.crt", "-CAkey", "ca.key", "-CAcreateserial",
        "-out", "rsa.crt", "-days", "30", "-extfile", "san.ext")
    rsa_chain = h.work / "rsa-fullchain.pem"
    rsa_chain.write_text((h.work / "rsa.crt").read_text("ascii") + (h.work / "ca.crt").read_text("ascii"), "ascii")
    return h.work / "ca.crt", chain, h.work / "srv.key", rsa_chain, h.work / "rsa.key"


def test_implicit_ftps_and_certificates(h):
    if not h.curl:
        record("FTPS ngầm định và chứng chỉ (curl)", None, "không có curl.exe của Windows")
        return
    make_file(h.client / "ngam-dinh.bin", 600_000)
    expected = sha256(h.client / "ngam-dinh.bin")

    def implicit_url(remote=""):
        return f"ftps://{HOST}:{IMPLICIT_PORT}/" + urllib.parse.quote(remote)

    # ----- Cổng FTPS ngầm định -----
    h.ctl("settings", "--ftps-implicit-port", str(IMPLICIT_PORT))
    status = h.ftp_status()
    check("FTPS ngầm định (ctl settings): cổng riêng mở cạnh cổng FTP thường",
          status["state"] == "running" and status["port"] == FTP_PORT and status["implicit_port"] == IMPLICIT_PORT, str(status))
    code_up, out_up = h.curl_run("ketoan", "-k", "-T", "ngam-dinh.bin", implicit_url("ngam-dinh.bin"))
    code_down, out_down = h.curl_run("ketoan", "-k", "-o", "ngam-dinh-ve.bin", implicit_url("ngam-dinh.bin"))
    entry = h.ftp_entry("/ngam-dinh.bin", lambda e: e["direction"] == "upload")
    check("FTPS ngầm định (curl ftps://): tải lên và tải xuống qua TLS bắt đầu ngay từ đầu, lịch sử ghi giao thức FTPS",
          code_up == 0 and code_down == 0 and sha256(h.shares["ketoan"] / "ngam-dinh.bin") == expected
          and sha256(h.client / "ngam-dinh-ve.bin") == expected and entry.get("protocol") == "ftps", f"{out_up} {out_down} {entry}")
    code, out = h.curl_run("ketoan", "--max-time", "8", "-l", f"ftp://{HOST}:{IMPLICIT_PORT}/")
    check("FTPS ngầm định: máy khách FTP không mã hóa nối vào cổng này không nhận được gì", code != 0, out)
    if h.winscp:
        login = f"ketoan:{PW['ketoan']}@{HOST}:{IMPLICIT_PORT}"
        code, out = h.winscp_ftp(f'ftps://{login}/ -certificate="{h.tls_fingerprint}"',
                                 ["put ngam-dinh.bin winscp-ngam-dinh.bin", "get winscp-ngam-dinh.bin ngam-dinh-winscp.bin"])
        check("FTPS ngầm định (WinSCP ftps://): kết nối khi ghim đúng fingerprint, truyền tệp khớp SHA-256",
              code == 0 and sha256(h.client / "ngam-dinh-winscp.bin") == expected, out[-500:])

    # ----- Chứng chỉ do CA cấp -----
    openssl = find_openssl()
    if not openssl:
        record("chứng chỉ do CA cấp (cần openssl)", None, "không có openssl")
    else:
        ca, chain, key, rsa_chain, rsa_key = issue_certificate(h, openssl, "ftp.kiem-thu.example")
        code, error = h.ctl("import-cert", "--cert", str(chain), "--key", str(h.work / "ca.key"), expect_error=True)
        check("chứng chỉ: khóa riêng không khớp với chứng chỉ bị từ chối, chứng chỉ đang dùng không đổi",
              code != 0 and "certificate_invalid" in error
              and h.ftp_status()["certificate"]["fingerprint_sha256"] == h.tls_fingerprint, error)
        info = h.ctl("import-cert", "--cert", str(chain), "--key", str(key))["status"]["ftp"]["certificate"]
        check("chứng chỉ (ctl import-cert): chứng chỉ do CA cấp được nhận, hiện đúng chủ thể, bên cấp và không còn là tự ký",
              info["subject"] == "ftp.kiem-thu.example" and info["issuer"] == "FyleServer Test CA"
              and not info["self_signed"] and info["fingerprint_sha256"] != h.tls_fingerprint, str(info))
        # Không còn -k: curl tự kiểm chuỗi chứng chỉ theo CA thử nghiệm, trên cả hai cổng.
        # CA thử nghiệm không có danh sách thu hồi nên Schannel được bảo bỏ qua bước kiểm tra thu hồi;
        # chuỗi chứng chỉ và tên máy chủ vẫn được kiểm tra đầy đủ.
        trusted = ["--cacert", str(ca), "--ssl-no-revoke"]
        code_explicit, out_explicit = h.curl_run("ketoan", "--ssl-reqd", *trusted, "-o", "ca-explicit.bin", h.ftp_url("ngam-dinh.bin"))
        code_implicit, out_implicit = h.curl_run("ketoan", *trusted, "-o", "ca-implicit.bin", implicit_url("ngam-dinh.bin"))
        code_untrusted, out_untrusted = h.curl_run("ketoan", "--ssl-reqd", "--ssl-no-revoke", "-l", h.ftp_url(""))
        check("chứng chỉ do CA cấp: curl tin chuỗi chứng chỉ mới mà không cần bỏ qua kiểm tra, trên cả cổng FTP (AUTH TLS) lẫn cổng ngầm định; "
              "không có CA đó thì curl từ chối",
              code_explicit == 0 and code_implicit == 0 and code_untrusted != 0
              and sha256(h.client / "ca-explicit.bin") == expected and sha256(h.client / "ca-implicit.bin") == expected,
              f"{out_explicit} | {out_implicit} | {out_untrusted}")
        rsa_info = h.ctl("import-cert", "--cert", str(rsa_chain), "--key", str(rsa_key))["status"]["ftp"]["certificate"]
        code_rsa, out_rsa = h.curl_run("ketoan", "--ssl-reqd", *trusted, "-o", "ca-rsa.bin", h.ftp_url("ngam-dinh.bin"))
        key_header = rsa_key.read_text("ascii").splitlines()[0]
        check("chứng chỉ do CA cấp với khóa RSA 2048 bit: nhập được và curl tin chuỗi chứng chỉ, tải xuống khớp SHA-256",
              rsa_info["fingerprint_sha256"] != info["fingerprint_sha256"] and not rsa_info["self_signed"]
              and code_rsa == 0 and sha256(h.client / "ca-rsa.bin") == expected, f"{key_header} | {rsa_info} | {out_rsa}")
        fresh = h.ctl("reset-cert")["status"]["ftp"]["certificate"]
        check("chứng chỉ (ctl reset-cert): tạo lại chứng chỉ tự ký với fingerprint mới",
              fresh["self_signed"]
              and fresh["fingerprint_sha256"] not in (info["fingerprint_sha256"], rsa_info["fingerprint_sha256"], h.tls_fingerprint), str(fresh))

    h.tls_fingerprint = h.ftp_status()["certificate"]["fingerprint_sha256"]
    h.ctl("settings", "--ftps-implicit-port", "0")
    check("FTPS ngầm định: tắt trong cấu hình thì cổng đóng lại, cổng FTP thường vẫn chạy",
          h.ftp_status()["implicit_port"] is None and h.ftp_status()["state"] == "running")


def test_existing_target_and_concurrency(h):
    make_file(h.client / "a.bin", 6 * 1024 * 1024)
    make_file(h.client / "b.bin", 6 * 1024 * 1024)
    first = h.sftp_popen("ketoan", ["put a.bin dong-thoi-a.bin"], limit_kbit=16000)
    second = h.sftp_popen("ketoan", ["put b.bin dong-thoi-b.bin"], limit_kbit=16000)
    seen = h.wait_for(lambda: len(h.live()["transfers"]) >= 2 and h.live(), timeout=15)
    check("hai phiên truyền đồng thời cùng hiện trong trạng thái tức thời",
          bool(seen) and len({t["session_id"] for t in seen["transfers"]}) == 2, str(seen))
    speeds = h.wait_for(lambda: [t["speed_bps"] for t in h.live()["transfers"]
                                 if t["speed_bps"] > 0], timeout=10)
    check("tốc độ truyền được báo theo thời gian thực", bool(speeds), str(speeds))
    first.wait(120), second.wait(120)
    check("hai tệp truyền đồng thời đều nguyên vẹn",
          sha256(h.shares["ketoan"] / "dong-thoi-a.bin") == sha256(h.client / "a.bin")
          and sha256(h.shares["ketoan"] / "dong-thoi-b.bin") == sha256(h.client / "b.bin"))

    # Hai phiên cùng ghi một đích: phiên đến sau bị từ chối, bản cũ còn nguyên tới khi xong.
    old_hash = sha256(h.shares["ketoan"] / "dong-thoi-a.bin")
    slow = h.sftp_popen("ketoan", ["put b.bin dong-thoi-a.bin"], limit_kbit=4000)
    h.wait_for(lambda: h.live()["transfers"], timeout=15)
    code, out = h.sftp_run("ketoan", ["put a.bin dong-thoi-a.bin"])
    check("hai phiên cùng ghi một đích: phiên sau bị từ chối", "Failure" in out or code != 0, out)
    check("tệp đích đã tồn tại: bản cũ giữ nguyên trong lúc bản mới đang tải lên",
          sha256(h.shares["ketoan"] / "dong-thoi-a.bin") == old_hash)
    slow.wait(180)
    check("tệp đích đã tồn tại: được thay nguyên tử khi máy khách đóng tệp",
          sha256(h.shares["ketoan"] / "dong-thoi-a.bin") == sha256(h.client / "b.bin"))


def test_disconnect_and_resume(h):
    make_file(h.client / "lon.bin", 12 * 1024 * 1024)
    expected = sha256(h.client / "lon.bin")
    target = h.shares["ketoan"] / "lon.bin"

    proc = h.sftp_popen("ketoan", ["put lon.bin"], limit_kbit=8000)
    h.wait_for(lambda: any(t["bytes"] > 1_500_000 for t in h.live()["transfers"]), timeout=30)
    kill_tree(proc)
    waiting = h.wait_for(lambda: h.live()["pending_uploads"] == 1 and not h.live()["transfers"],
                         timeout=20)
    check("mất kết nối giữa chừng: phần đã nhận được giữ lại để tiếp tục", bool(waiting), str(h.live()))
    check("mất kết nối giữa chừng: tên đích chưa được công bố", not target.exists())
    entry = next((e for e in h.history() if e["path"] == "/lon.bin"), {})
    check("lịch sử ghi Bị ngắt kèm lý do mất kết nối",
          entry.get("status") == "interrupted" and entry.get("reason_code") == "connection_lost",
          str(entry))

    code, out = h.sftp_run("kho", ["ls -la /"])
    check("tài khoản khác không thấy bản tải dở", "lon.bin" not in out, out)
    code, out = h.sftp_run("ketoan", ["ls -l lon.bin"])
    rows = [line.split() for line in out.splitlines()
            if line.startswith("-") and line.rstrip().endswith("lon.bin")]
    partial = int(rows[0][4]) if rows else 0
    check("tài khoản đang tải thấy bản dở dưới tên đích với đúng số byte đã nhận",
          0 < partial < 12 * 1024 * 1024, out)

    code, out = h.sftp_run("ketoan", ["reput lon.bin"])
    check("OpenSSH reput: tiếp tục từ offset và SHA-256 khớp",
          code == 0 and target.exists() and sha256(target) == expected, out)
    resumed = next((e for e in h.history() if e["path"] == "/lon.bin"), {})
    check("lượt tiếp tục chỉ gửi phần còn thiếu",
          resumed.get("status") == "completed" and resumed.get("start_offset") == partial
          and resumed.get("bytes") == 12 * 1024 * 1024 - partial, str(resumed))
    check("không còn bản tải dở sau khi hoàn tất", h.live()["pending_uploads"] == 0)

    if h.psftp:
        proc = h.sftp_popen("ketoan", ["put lon.bin lon-psftp.bin"], limit_kbit=8000)
        h.wait_for(lambda: any(t["bytes"] > 1_500_000 for t in h.live()["transfers"]), timeout=30)
        kill_tree(proc)
        h.wait_for(lambda: h.live()["pending_uploads"] == 1, timeout=20)
        code, out = h.psftp_run("ketoan", ["reput lon.bin lon-psftp.bin"])
        done = h.shares["ketoan"] / "lon-psftp.bin"
        check("psftp reput: tiếp tục từ offset và SHA-256 khớp",
              code == 0 and done.exists() and sha256(done) == expected, out)
    else:
        record("psftp reput", None, "không có psftp")

    # Tải xuống dở rồi tiếp tục.
    local = h.client / "tai-xuong.bin"
    proc = h.sftp_popen("ketoan", ["get lon.bin tai-xuong.bin"], limit_kbit=8000)
    h.wait_for(lambda: local.exists() and local.stat().st_size > 1_500_000, timeout=30)
    kill_tree(proc)
    cut = h.wait_for(lambda: next((e for e in h.history() if e["path"] == "/lon.bin"
                                   and e["direction"] == "download" and e["status"] == "interrupted"), None), timeout=20)
    check("tải xuống bị tắt giữa chừng: lịch sử ghi Bị ngắt, máy chủ không còn lượt truyền treo",
          bool(cut) and cut.get("reason_code") == "connection_lost" and not h.live()["transfers"],
          f"{cut} {h.live()['transfers']}")
    code, out = h.sftp_run("ketoan", ["reget lon.bin tai-xuong.bin"])
    check("OpenSSH reget: tiếp tục tải xuống và SHA-256 khớp",
          code == 0 and sha256(local) == expected, out)


def test_admin_actions_on_live_sessions(h):
    make_file(h.shares["kho"] / "cham.bin", 8 * 1024 * 1024)
    proc = h.sftp_popen("kho", ["get cham.bin kho-cham.bin"], limit_kbit=4000)
    h.wait_for(lambda: h.live()["transfers"], timeout=20)
    reply = h.ctl("set-account", "kho", "--disable")
    proc.wait(30)
    check("vô hiệu hóa tài khoản ngắt ngay phiên đang mở", reply["disconnected_sessions"] == 1
          and h.wait_for(lambda: not h.live()["sessions"], timeout=10) is not None, str(reply))
    entry = next((e for e in h.history() if e["path"] == "/cham.bin"), {})
    check("lịch sử ghi lý do tài khoản bị vô hiệu hóa",
          entry.get("status") == "interrupted" and entry.get("reason_code") == "account_disabled",
          str(entry))
    h.ctl("set-account", "kho", "--enable")

    proc = h.sftp_popen("ketoan", ["put lon.bin thu-hoi.bin"], limit_kbit=4000)
    h.wait_for(lambda: any(t["bytes"] > 500_000 for t in h.live()["transfers"]), timeout=20)
    h.ctl("set-account", "ketoan", "--access", "ro")
    proc.wait(60)
    entry = h.wait_for(lambda: next((e for e in h.history() if e["path"] == "/thu-hoi.bin"), None))
    check("hạ quyền xuống Chỉ đọc có hiệu lực ngay với tệp đang tải lên",
          entry and entry["status"] == "failed" and entry["reason_code"] == "permission_revoked"
          and not (h.shares["ketoan"] / "thu-hoi.bin").exists(), str(entry))
    h.ctl("set-account", "ketoan", "--access", "rw")


def test_stop_modes(h):
    proc = h.sftp_popen("ketoan", ["get lon.bin doi.bin"], limit_kbit=16000)
    h.wait_for(lambda: h.live()["transfers"], timeout=20)
    idle = h.sftp_popen("kho", ["pwd"] + ["ls"] * 400, limit_kbit=8)
    h.wait_for(lambda: len(h.live()["sessions"]) >= 2, timeout=20)
    h.ctl("stop")
    state = h.listener()
    check("dừng kiểu đợi: báo số phiên và tệp còn đang truyền",
          state["state"] == "draining" and state["draining_transfers"] == 1, str(state))
    code, out = h.sftp_run("ketoan", ["pwd"], timeout=30)
    check("dừng kiểu đợi: không nhận kết nối mới", code != 0, out)
    proc.wait(120)
    stopped = h.wait_for(lambda: h.listener()["state"] == "stopped", timeout=30)
    check("dừng kiểu đợi: tệp đang truyền hoàn tất rồi listener mới tắt",
          bool(stopped) and sha256(h.client / "doi.bin") == sha256(h.client / "lon.bin"),
          str(h.listener()))
    kill_tree(idle)

    h.ctl("start")
    pending_before = h.live()["pending_uploads"]
    proc = h.sftp_popen("ketoan", ["put lon.bin dung-ngay.bin"], limit_kbit=8000)
    h.wait_for(lambda: any(t["bytes"] > 1_000_000 for t in h.live()["transfers"]), timeout=30)
    h.ctl("stop", "--now")
    proc.wait(30)
    state = h.listener()
    entry = next((e for e in h.history() if e["path"] == "/dung-ngay.bin"), {})
    check("dừng ngay: mọi phiên bị ngắt và listener tắt",
          state["state"] == "stopped" and not h.live()["sessions"], str(state))
    check("dừng ngay: lịch sử ghi lý do máy chủ dừng, phần đã nhận được giữ lại",
          entry.get("status") == "interrupted" and entry.get("reason_code") == "server_stopped"
          and h.live()["pending_uploads"] == pending_before + 1, str(entry))


def test_restart_persistence(h):
    before = h.ctl("snapshot")["snapshot"]
    history_before = len(h.history(200))
    h.kill_server()
    h.start_server()
    after = h.ctl("snapshot")["snapshot"]
    check("khởi động lại: fingerprint host key không đổi",
          after["status"]["host_key"] == before["status"]["host_key"])
    check("khởi động lại: tài khoản, quyền và cấu hình được giữ",
          after["accounts"] == before["accounts"]
          and after["status"]["settings"] == before["status"]["settings"])
    check("khởi động lại: lịch sử truyền được giữ", len(h.history(200)) == history_before)
    check("khởi động lại: listener giữ trạng thái tắt do quản trị viên đã dừng",
          after["status"]["listener"]["state"] == "stopped")
    h.ctl("start")
    ftp_after = h.ftp_status()
    if h.tls_fingerprint:
        check("khởi động lại: FTP bật lại cùng máy chủ, fingerprint chứng chỉ TLS không đổi",
              ftp_after["state"] == "running" and ftp_after["port"] == FTP_PORT
              and ftp_after["certificate"]["fingerprint_sha256"] == h.tls_fingerprint, str(ftp_after))
    if h.kept_key:
        code, out = h.sftp_key_run("ketoan", h.kept_key, ["pwd"])
        check("khởi động lại: khóa SSH đã cấp vẫn đăng nhập được", code == 0, out)
    code, out = h.sftp_run("ketoan", ["reput lon.bin dung-ngay.bin"])
    done = h.shares["ketoan"] / "dung-ngay.bin"
    check("khởi động lại: bản tải dở vẫn tiếp tục được",
          code == 0 and done.exists() and sha256(done) == sha256(h.client / "lon.bin"), out)


def test_environment_failures(h):
    blocker = __import__("socket").socket()
    blocker.bind((HOST, 0))
    blocker.listen(1)
    taken = blocker.getsockname()[1]
    code, error = h.ctl("settings", "--port", str(taken), expect_error=True)
    check("cổng bị chiếm: báo đúng lỗi và listener cũ vẫn chạy",
          code != 0 and "port_in_use" in error and h.listener()["port"] == PORT, error)
    blocker.close()

    locked = h.work / "khoa"
    locked.mkdir()
    (locked / "x.txt").write_text("x")
    user = os.environ.get("USERNAME", "")
    subprocess.run(["icacls", str(locked), "/deny", f"{user}:(OI)(CI)(RD,WD,AD)"], capture_output=True)
    status = h.ctl("check-folder", str(locked))["status"]
    check("thư mục thiếu quyền NTFS: báo lỗi quyền mà service quan sát được",
          status["state"] == "access_denied" and status["os_code"] == 5, str(status))
    subprocess.run(["icacls", str(locked), "/remove:d", user], capture_output=True)
    status = h.ctl("check-folder", str(h.work / "khong-co"))["status"]
    check("thư mục không tồn tại: báo đúng trạng thái", status["state"] == "not_found", str(status))


def expect_quiet(h, group):
    """Trước mỗi nhóm kiểm thử, máy chủ không được còn phiên hay lượt truyền nào của nhóm trước.

    Một phiên sót lại làm các bước "đợi tới khi có lượt truyền" của nhóm sau trả về sớm và
    kéo theo hàng loạt lỗi khó đọc; ở đây lỗi được báo ngay tại gốc và phiên sót bị ngắt.
    """
    def quiet():
        live = h.live()
        return not live["sessions"] and not live["transfers"]
    if h.wait_for(quiet, timeout=15):
        return
    live = h.live()
    stale = [{key: item.get(key) for key in ("id", "protocol", "username", "client_addr", "client_software", "file_name", "bytes")
              if key in item} for item in live["sessions"] + live["transfers"]]
    record(f"{group}: máy chủ còn phiên hoặc lượt truyền sót lại từ nhóm trước", False, json.dumps(stale, ensure_ascii=False))
    for session in live["sessions"]:
        h.ctl("kick", str(session["id"]), expect_error=True)
    h.wait_for(quiet, timeout=10)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", default=str(ROOT / "target" / "debug" / "fyleserver-service.exe"))
    parser.add_argument("--keep", action="store_true", help="giữ thư mục làm việc để xem lại")
    args = parser.parse_args()
    harness = Harness(Path(args.exe))
    if not harness.sftp:
        print("Không tìm thấy OpenSSH sftp.exe")
        return 2
    print(f"sftp={harness.sftp}\npsftp={harness.psftp}\nwinscp={harness.winscp}\n"
          f"fzsftp={harness.fzsftp}\ncurl={harness.curl}\nftp.exe={harness.ftp_exe}\nwork={harness.work}")
    try:
        harness.start_server()
        for test in (test_accounts_and_login, test_vietnamese_roundtrip,
                     test_ssh_keys, test_permissions_and_isolation, test_filezilla_engine,
                     test_ftp_and_ftps, test_account_limits, test_upload_hooks, test_extra_folders,
                     test_backup_restore_and_traffic, test_implicit_ftps_and_certificates,
                     test_existing_target_and_concurrency,
                     test_disconnect_and_resume, test_admin_actions_on_live_sessions,
                     test_stop_modes, test_restart_persistence, test_environment_failures):
            try:
                expect_quiet(harness, test.__name__)
                test(harness)
            except Exception as error:  # noqa: BLE001 - ghi nhận rồi chạy tiếp các nhóm khác
                record(f"{test.__name__} (lỗi khi chạy)", False, repr(error))
    finally:
        harness.kill_server()
        if not args.keep:
            shutil.rmtree(harness.work, ignore_errors=True)
    passed = sum(1 for _, ok, _ in results if ok)
    failed = sum(1 for _, ok, _ in results if ok is False)
    skipped = sum(1 for _, ok, _ in results if ok is None)
    print(f"\nKết quả: {passed} đạt, {failed} lỗi, {skipped} bỏ qua")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
