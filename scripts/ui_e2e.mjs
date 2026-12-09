#!/usr/bin/env node
// Kiểm thử đầu-cuối giao diện FyleServer trên ứng dụng desktop thật.
//
// Kịch bản chạy service ở chế độ console với thư mục dữ liệu tạm, mở ứng dụng
// desktop (WebView2) và điều khiển nó qua Chrome DevTools Protocol bằng sự kiện
// chuột/bàn phím thật, trong khi máy khách OpenSSH sftp truyền tệp thật. Hộp thoại
// chọn thư mục của Windows được điều khiển bằng UI Automation.
//
//   node scripts/ui_e2e.mjs [--profile debug|release] [--out <thư mục ảnh chụp>]
//
// Với --profile debug, ứng dụng tải giao diện từ `pnpm dev` (cổng 1420) nên máy chủ
// Vite phải đang chạy. Với --profile release, giao diện đã được nhúng trong tệp exe.

import { execFile, spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { closeSync, existsSync, mkdirSync, openSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import net from "node:net";
import path from "node:path";
import { promisify } from "node:util";
import { connectCdp, find, sleep } from "./ui/cdp.mjs";

const run = promisify(execFile);
const ROOT = path.resolve(import.meta.dirname, "..");
const argv = process.argv.slice(2);
const option = (name, fallback) => (argv.includes(`--${name}`) ? argv[argv.indexOf(`--${name}`) + 1] : fallback);

const PROFILE = option("profile", "debug");
const OUT = path.resolve(option("out", path.join(ROOT, ".test-data", "ui-e2e")));
const WORK = path.join(OUT, "work");
const DATA = path.join(WORK, "data");
const CLIENT = path.join(WORK, "client");
const SHARE = { ketoan: path.join(WORK, "Chia sẻ", "Kế toán"), kho: path.join(WORK, "Chia sẻ", "Kho hàng") };
const TARGET = process.env.CARGO_TARGET_DIR ? path.resolve(process.env.CARGO_TARGET_DIR) : path.join(ROOT, "target");
const SERVICE = path.join(TARGET, PROFILE, "fyleserver-service.exe");
const DESKTOP = path.join(TARGET, PROFILE, "FyleServer.exe");
const OPENSSH = "C:\\Windows\\System32\\OpenSSH";
const CURL = "C:\\Windows\\System32\\curl.exe";
const PIPE = String.raw`\\.\pipe\FyleServer.UiE2E`;
const CDP_PORT = 9223;
const PASSWORDS = { ketoan: "MatKhau-KeToan-1", kho: "MatKhau-Kho-2024" };
const VN_NAME = "Báo cáo quý 3 – bản cuối.txt";
const MB = 1024 * 1024;

const results = [];
function check(name, ok, detail = "") {
  results.push({ name, ok: !!ok, detail: ok ? "" : String(detail) });
  console.log(`[${ok ? "PASS" : "FAIL"}] ${name}${ok || !detail ? "" : ` - ${String(detail).slice(0, 600)}`}`);
}
const sha256 = (file) => createHash("sha256").update(readFileSync(file)).digest("hex");
const js = (value) => JSON.stringify(value);

let service = null;
let desktop = null;
let ui = null;
const endpoint = { host: "127.0.0.1", port: 0 };

function freePort(host) {
  return new Promise((resolve, reject) => {
    const probe = net.createServer();
    probe.once("error", reject);
    probe.listen(0, host, () => {
      const { port } = probe.address();
      probe.close(() => resolve(port));
    });
  });
}

function startService() {
  const log = openSync(path.join(WORK, "service.log"), "a");
  service = spawn(SERVICE, ["console", "--data-dir", DATA, "--pipe", PIPE], { stdio: ["ignore", log, log], windowsHide: true });
  closeSync(log);
}

async function ctl(...args) {
  const { stdout } = await run(SERVICE, ["ctl", "--pipe", PIPE, ...args], { encoding: "utf8", windowsHide: true });
  return JSON.parse(stdout);
}

async function waitService() {
  for (let attempt = 0; attempt < 150; attempt++) {
    try {
      return await ctl("status");
    } catch {
      await sleep(100);
    }
  }
  throw new Error("service không khởi động");
}

async function cdpPortOpen() {
  try {
    await fetch(`http://127.0.0.1:${CDP_PORT}/json/version`);
    return true;
  } catch {
    return false;
  }
}

async function startDesktop() {
  for (let attempt = 0; attempt < 50 && (await cdpPortOpen()); attempt++) await sleep(200);
  desktop = spawn(DESKTOP, [], {
    stdio: "ignore",
    env: {
      ...process.env,
      FYLESERVER_PIPE: PIPE,
      FYLESERVER_SERVICE_EXE: SERVICE,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${CDP_PORT}`,
      WEBVIEW2_USER_DATA_FOLDER: path.join(WORK, "webview"),
    },
  });
  ui = await connectCdp(CDP_PORT, 40000);
  await ui.waitFor(`!!document.querySelector(".sidebar")`, "giao diện hiển thị", 40000);
}

/** Đóng cửa sổ như người dùng bấm nút X (WM_CLOSE), không ép tắt tiến trình. */
async function closeDesktop() {
  ui?.close();
  ui = null;
  const child = desktop;
  desktop = null;
  const exited = new Promise((resolve) => child.once("exit", () => resolve(true)));
  await run("taskkill", ["/PID", String(child.pid)]).catch(() => undefined);
  const graceful = await Promise.race([exited, sleep(10000).then(() => false)]);
  if (!graceful) child.kill();
  return graceful;
}

/** Tắt một máy khách cùng tiến trình con của nó: sftp.exe chạy ssh.exe, và ssh.exe mới là bên giữ kết nối. */
const killTree = (child) => run("taskkill", ["/F", "/T", "/PID", String(child.pid)]).catch(() => undefined);

function sftp(user, commands, { limit, password } = {}) {
  const args = ["-P", String(endpoint.port), "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=NUL",
    "-o", "PreferredAuthentications=password", "-o", "NumberOfPasswordPrompts=1", "-o", "LogLevel=ERROR"];
  if (limit) args.push("-l", String(limit));
  args.push(`${user}@${endpoint.host}`);
  const child = spawn(path.join(OPENSSH, "sftp.exe"), args, {
    cwd: CLIENT,
    windowsHide: true,
    env: { ...process.env, SSH_ASKPASS: path.join(WORK, "askpass.cmd"), SSH_ASKPASS_REQUIRE: "force", DISPLAY: "fyle", FYLE_PW: password ?? PASSWORDS[user] ?? "khong-co" },
  });
  let output = "";
  for (const stream of [child.stdout, child.stderr]) stream.setEncoding("utf8").on("data", (chunk) => (output += chunk));
  child.stdin.end(`${commands.join("\n")}\n`);
  const done = new Promise((resolve) => child.on("exit", (code) => resolve({ code, output })));
  return { child, done };
}

/** Chạy curl của Windows làm máy khách FTP/FTPS. Chứng chỉ máy chủ là tự ký nên dùng -k. */
async function curl(user, args, { tls = false } = {}) {
  const base = ["-sS", "--user", `${user}:${PASSWORDS[user]}`, ...(tls ? ["--ssl-reqd", "-k"] : [])];
  try {
    const { stdout, stderr } = await run(CURL, [...base, ...args], { cwd: CLIENT, windowsHide: true, encoding: "utf8" });
    return { code: 0, output: `${stdout}${stderr}`.trim() };
  } catch (error) {
    return { code: error.code ?? 1, output: `${error.stdout ?? ""}${error.stderr ?? ""}`.trim() };
  }
}
const ftpUrl = (remote = "") => `ftp://${endpoint.host}:${endpoint.ftpPort}/${encodeURIComponent(remote)}`;
const setSelect = (finder, value) => ui.evaluate(`(() => { const el = ${finder}; Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(el, ${js(value)}); el.dispatchEvent(new Event("change", { bubbles: true })); })()`);
const saveSettings = async () => {
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  await ui.waitFor(`!(${find.text("button", "Lưu thay đổi")})`, "nút Lưu thay đổi ẩn sau khi lưu");
};

// ----- Trợ giúp giao diện -----
const exists = (finder) => ui.evaluate(`!!(${finder})`);
const badge = () => ui.evaluate(`document.querySelector(".connection .badge")?.textContent ?? ""`);
const waitBadge = (text, timeout = 20000) => ui.waitFor(`document.querySelector(".connection .badge")?.textContent === ${js(text)}`, `trạng thái "${text}"`, timeout);
const waitToast = (text) => ui.waitFor(`[...document.querySelectorAll(".toast")].some((el) => el.textContent.includes(${js(text)}))`, `thông báo "${text}"`);
const waitDialog = (open) => ui.waitFor(`${open ? "!!" : "!"}document.querySelector("dialog[open]")`, open ? "hộp thoại mở" : "hộp thoại đóng");
const dialogText = () => ui.evaluate(`document.querySelector("dialog[open]")?.innerText ?? ""`);
const rows = () => ui.evaluate(`[...document.querySelectorAll(".table tbody tr")].map((tr) => [...tr.cells].map((td) => td.textContent.trim().replace(/\\s+/g, " ")))`);
const rowOf = (name) => `[...document.querySelectorAll(".table tbody tr")].find((tr) => tr.cells[0]?.textContent.includes(${js(name)}))`;
const waitRow = (name, timeout = 20000) => ui.waitFor(`(() => { const row = ${rowOf(name)}; return row ? [...row.cells].map((td) => td.textContent.trim().replace(/\\s+/g, " ")) : null; })()`, `dòng "${name}"`, timeout);
const pathRows = () => ui.evaluate(`[...document.querySelectorAll(".table tbody tr")].map((tr) => ({ path: tr.querySelector(".path-full")?.title ?? "", shown: tr.querySelector(".path-full")?.innerText ?? "", text: tr.innerText.replace(/\\s+/g, " ") }))`);
// Phần đuôi của mọi đường dẫn (thư mục cuối) phải nằm trọn trong ô của nó; phần đầu được phép bị cắt bằng dấu ba chấm.
const pathTailsVisible = () => ui.evaluate(`[...document.querySelectorAll(".path-tail")].every((tail) => {
  const cell = tail.closest("td, dd").getBoundingClientRect();
  const box = tail.getBoundingClientRect();
  return box.width > 0 && box.left >= cell.left && box.right <= cell.right - 4;
})`);
async function nav(label, title) {
  await ui.click(find.nav(label), `mục ${label}`);
  await ui.waitFor(`document.querySelector(".page-head h1")?.textContent === ${js(title)}`, `màn hình ${title}`);
}
async function shot(name) {
  writeFileSync(path.join(OUT, `${name}.png`), await ui.screenshot());
}
async function addFolderByTyping(folder) {
  await ui.click(find.text("button", "Thêm thư mục"), "nút Thêm thư mục");
  await waitDialog(true);
  await ui.type(find.label("Đường dẫn Windows"), folder, "ô đường dẫn");
  await ui.click(find.text("button", "Thêm thư mục"), "nút xác nhận thêm thư mục");
}
async function startListenerFromUi() {
  await ui.click(find.text("button", "Bật máy chủ"), "nút Bật máy chủ");
  await waitBadge("Đang chạy");
}

// ----- Các bước của kịch bản -----
async function stepFirstRun() {
  await ui.waitFor(`document.querySelector(".page-head h1")?.textContent === "Máy chủ"`, "màn hình Tổng quan", 40000);
  const real = await ui.evaluate(`"__TAURI_INTERNALS__" in window && !document.querySelector(".preview-tag")`);
  check("giao diện chạy trong ứng dụng desktop và dùng trạng thái thật của service", real);
  check("lần đầu mở: máy chủ đang tắt và có nút Bật máy chủ", (await badge()) === "Đang tắt" && (await exists(find.text("button", "Bật máy chủ"))));
  check("thanh điều hướng có đúng 5 mục", js(await ui.evaluate(`[...document.querySelectorAll(".nav-item span:first-of-type")].map((el) => el.textContent)`)) === js(["Tổng quan", "Tài khoản", "Thư mục", "Truyền tệp", "Cài đặt"]));
  // Thanh tiêu đề riêng: nút phóng to đổi cửa sổ sang trạng thái phóng to rồi khôi phục lại.
  await ui.click(find.aria("Phóng to"), "nút Phóng to");
  await ui.waitFor(`!!(${find.aria("Khôi phục")})`, "cửa sổ đã phóng to");
  await ui.click(find.aria("Khôi phục"), "nút Khôi phục");
  await ui.waitFor(`!!(${find.aria("Phóng to")})`, "cửa sổ đã khôi phục");
  check("thanh tiêu đề riêng: nút phóng to và khôi phục cửa sổ hoạt động, có đủ nút Thu nhỏ và Đóng", (await exists(find.aria("Thu nhỏ"))) && (await exists(find.aria("Đóng"))));
  await shot("01-first-run");
}

async function stepWizard() {
  const quick = path.join(WORK, "Chia sẻ", "Thiết lập nhanh");
  const password = "MatKhau-Nhanh-1";
  mkdirSync(quick, { recursive: true });
  writeFileSync(path.join(quick, "xin-chao.txt"), "xin chào\n");
  const next = () => ui.click(find.text("button", "Tiếp tục"), "nút Tiếp tục");
  const stepsOf = () => ui.evaluate(`[...document.querySelectorAll("dialog[open] .wizard-steps li")].map((li) => (li.getAttribute("aria-current") ? "*" : "") + li.textContent.replace(/^[✓0-9]/, ""))`);

  await ui.click(find.text("button", "Thiết lập nhanh"), "nút Thiết lập nhanh");
  await waitDialog(true);
  check("Thiết lập nhanh: hộp thoại có đúng ba bước Thư mục, Tài khoản, Máy chủ và bắt đầu ở bước 1", js(await stepsOf()) === js(["*Thư mục", "Tài khoản", "Máy chủ"]), js(await stepsOf()));

  await ui.type(find.label("Thư mục chia sẻ"), path.join(WORK, "không-có"), "ô Thư mục chia sẻ");
  await next();
  await ui.waitFor(`document.querySelector("dialog[open] .field-error")?.textContent.includes("không tồn tại")`, "lỗi thư mục không tồn tại");
  check("Thiết lập nhanh bước 1: thư mục không tồn tại bị chặn ngay tại ô nhập, chưa sang bước 2", (await stepsOf())[0] === "*Thư mục");
  await ui.type(find.label("Thư mục chia sẻ"), quick, "ô Thư mục chia sẻ");
  await next();
  await ui.waitFor(`!!(${find.label("Tên đăng nhập")})`, "bước 2 của Thiết lập nhanh");

  await ui.type(find.label("Tên đăng nhập"), "nhanh", "ô Tên đăng nhập");
  await ui.type(find.label("Mật khẩu"), "ngan", "ô Mật khẩu");
  await next();
  await ui.waitFor(`document.querySelector("dialog[open] .field-error")?.textContent.includes("ít nhất 8 ký tự")`, "lỗi mật khẩu ngắn");
  check("Thiết lập nhanh bước 2: mật khẩu quá ngắn bị chặn tại ô Mật khẩu", (await stepsOf())[1] === "*Tài khoản");
  await ui.type(find.label("Mật khẩu"), password, "ô Mật khẩu");
  await ui.click(find.text("button", "Chỉ đọc"), "quyền Chỉ đọc");
  await next();
  await ui.waitFor(`!!(${find.label("Cổng")})`, "bước 3 của Thiết lập nhanh");

  const select = find.label("Địa chỉ lắng nghe");
  await ui.waitFor(`[...(${select})?.options ?? []].some((o) => o.value === "127.0.0.1")`, "danh sách địa chỉ mạng trong Thiết lập nhanh");
  const port = await freePort("127.0.0.1");
  await ui.evaluate(`(() => { const el = ${select}; Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(el, "127.0.0.1"); el.dispatchEvent(new Event("change", { bubbles: true })); })()`);
  await ui.type(find.label("Cổng"), String(port), "ô Cổng");
  await shot("01a-wizard-step3");
  await ui.click(find.text("button", "Hoàn tất và bật máy chủ"), "nút Hoàn tất và bật máy chủ");
  await waitDialog(false);
  await waitBadge("Đang chạy");
  const address = await ui.evaluate(`document.querySelector(".address")?.textContent`);
  const snapshot = (await ctl("snapshot")).snapshot;
  const account = snapshot.accounts[0];
  check("Thiết lập nhanh: hoàn tất tạo tài khoản với đúng thư mục và quyền, lưu địa chỉ và cổng, rồi bật máy chủ",
    address === `sftp://127.0.0.1:${port}` && snapshot.accounts.length === 1 && account.username === "nhanh" && account.access === "read_only"
      && account.folder_path === quick && snapshot.status.listener.state === "running", `${address} ${js(snapshot.accounts)}`);

  endpoint.host = "127.0.0.1";
  endpoint.port = port;
  writeFileSync(path.join(CLIENT, "cam.txt"), "không được ghi");
  const client = await sftp("nhanh", ["ls", "put cam.txt"], { password }).done;
  check("Thiết lập nhanh: máy khách OpenSSH đăng nhập bằng tài khoản vừa tạo, thấy tệp trong thư mục và bị chặn ghi vì Chỉ đọc",
    client.output.includes("xin-chao.txt") && !existsSync(path.join(quick, "cam.txt")), client.output);

  // Trả ứng dụng về trạng thái ban đầu cho các bước sau.
  await ui.click(find.text("button", "Dừng máy chủ"), "nút Dừng máy chủ");
  await waitBadge("Đang tắt");
  await nav("Tài khoản", "Tài khoản");
  await ui.click(find.aria("Xóa tài khoản nhanh"), "nút xóa tài khoản nhanh");
  await waitDialog(true);
  await ui.click(find.text("button", "Xóa tài khoản"), "nút xác nhận xóa");
  await waitDialog(false);
  await nav("Thư mục", "Thư mục");
  await ui.click(find.aria("Gỡ thư mục khỏi danh sách"), "nút gỡ thư mục");
  await ui.waitFor(`document.querySelectorAll(".table tbody tr").length === 0`, "danh sách thư mục trống");
  const cleared = (await ctl("snapshot")).snapshot;
  check("xóa tài khoản và gỡ thư mục từ giao diện: service không còn tài khoản hay thư mục nào, tệp trên đĩa còn nguyên",
    cleared.accounts.length === 0 && cleared.folders.length === 0 && existsSync(path.join(quick, "xin-chao.txt")), js(cleared.accounts));
}

async function stepPickFolder() {
  await nav("Thư mục", "Thư mục");
  await ui.click(find.text("button", "Thêm thư mục"), "nút Thêm thư mục");
  await waitDialog(true);
  const picker = run("powershell.exe", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.join(ROOT, "scripts", "ui", "pick_folder.ps1"),
    "-ProcessId", String(desktop.pid), "-Path", SHARE.ketoan], { encoding: "utf8", windowsHide: true }).catch((error) => ({ stdout: `${error.stdout ?? ""}${error.message}` }));
  await ui.click(find.text("button", "Chọn…"), "nút Chọn…");
  const picked = (await picker).stdout;
  check("nút Chọn… mở hộp thoại chọn thư mục của Windows", picked.includes("TITLE=Chọn thư mục chia sẻ") && picked.includes("OK"), picked);
  await ui.waitFor(`document.querySelector("dialog[open] input")?.value === ${js(SHARE.ketoan)}`, "đường dẫn đã chọn điền vào ô nhập");
  await ui.click(find.text("button", "Thêm thư mục"), "nút xác nhận thêm thư mục");
  await waitDialog(false);
  const list = await pathRows();
  check("thư mục vừa chọn hiện trong danh sách với tình trạng truy cập thật của service",
    list.length === 1 && list[0].path === SHARE.ketoan && list[0].text.includes("Đọc và ghi được") && list[0].text.includes("Chưa cấp cho tài khoản nào"), js(list));
  const visiblePath = (list[0]?.shown ?? "").split("\n").join("");
  check("đường dẫn dài được rút gọn phần giữa nhưng vẫn giữ ổ đĩa và thư mục cuối",
    visiblePath.startsWith(SHARE.ketoan.slice(0, 2)) && visiblePath.endsWith(path.join(path.sep, "Chia sẻ", "Kế toán")) && (await pathTailsVisible()), js(list));
}

async function stepAccounts() {
  await nav("Tài khoản", "Tài khoản");
  await ui.click(find.text("button", "Thêm tài khoản"), "nút Thêm tài khoản");
  await waitDialog(true);
  await ui.type(find.label("Tên đăng nhập"), "ketoan", "ô Tên đăng nhập");
  await ui.type(find.label("Mật khẩu"), "ngan", "ô Mật khẩu");
  await ui.type(find.label("Thư mục"), SHARE.ketoan, "ô Thư mục");
  await ui.click(find.text("button", "Đọc/Ghi"), "quyền Đọc/Ghi");
  await ui.click(find.text("button", "Tạo tài khoản"), "nút Tạo tài khoản");
  await ui.waitFor(`document.querySelector("dialog[open] .field-error")?.textContent.includes("ít nhất 8 ký tự")`, "lỗi mật khẩu ngắn");
  check("mật khẩu quá ngắn bị service từ chối, lỗi hiện ngay tại ô Mật khẩu", true);
  await ui.type(find.label("Mật khẩu"), PASSWORDS.ketoan, "ô Mật khẩu");
  await ui.click(find.text("button", "Tạo tài khoản"), "nút Tạo tài khoản");
  await waitDialog(false);

  await ui.click(find.text("button", "Thêm tài khoản"), "nút Thêm tài khoản");
  await waitDialog(true);
  await ui.type(find.label("Tên đăng nhập"), "kho", "ô Tên đăng nhập");
  await ui.type(find.label("Mật khẩu"), PASSWORDS.kho, "ô Mật khẩu");
  await ui.type(find.label("Thư mục"), SHARE.kho, "ô Thư mục");
  await ui.click(find.text("button", "Tạo tài khoản"), "nút Tạo tài khoản");
  await waitDialog(false);

  await ui.click(find.text("button", "Thêm tài khoản"), "nút Thêm tài khoản");
  await waitDialog(true);
  await ui.type(find.label("Tên đăng nhập"), "KETOAN", "ô Tên đăng nhập");
  await ui.type(find.label("Mật khẩu"), "mat-khau-khac-1", "ô Mật khẩu");
  await ui.type(find.label("Thư mục"), SHARE.kho, "ô Thư mục");
  await ui.click(find.text("button", "Tạo tài khoản"), "nút Tạo tài khoản");
  await ui.waitFor(`document.querySelector("dialog[open] .field-error")?.textContent.includes("đã được dùng")`, "lỗi trùng tên");
  check("tên đăng nhập trùng bị từ chối với thông báo rõ ràng", true);
  await ui.click(find.text("button", "Hủy"), "nút Hủy");
  await waitDialog(false);

  const table = await rows();
  const ketoan = table.find((row) => row[0] === "ketoan");
  const kho = table.find((row) => row[0] === "kho");
  check("bảng Tài khoản hiện hai tài khoản với đúng quyền và trạng thái",
    table.length === 2 && ketoan?.[2] === "Đọc/Ghi" && kho?.[2] === "Chỉ đọc" && ketoan?.[3] === "Đang bật", js(table));
  await shot("02-accounts");
  await nav("Thư mục", "Thư mục");
  const folders = await pathRows();
  check("màn hình Thư mục liệt kê tài khoản được cấp quyền trên từng thư mục",
    folders.length === 2 && folders.some((row) => row.path === SHARE.ketoan && row.text.includes("ketoan · Đọc/Ghi"))
      && folders.some((row) => row.path === SHARE.kho && row.text.includes("kho · Chỉ đọc")), js(folders));
}

async function stepSettings() {
  await nav("Cài đặt", "Cài đặt");
  check("Cài đặt: chưa chỉnh gì thì không có nút Lưu thay đổi", !(await exists(find.text("button", "Lưu thay đổi"))));
  const select = find.label("Địa chỉ lắng nghe");
  const addresses = await ui.waitFor(`(() => { const options = [...(${select})?.options ?? []].map((o) => o.value); return options.length > 1 ? options : null; })()`, "danh sách địa chỉ mạng của máy");
  endpoint.host = addresses.find((value) => value !== "0.0.0.0" && !value.startsWith("127.")) ?? "127.0.0.1";
  endpoint.port = await freePort(endpoint.host);
  await ui.evaluate(`(() => { const el = ${select}; Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(el, ${js(endpoint.host)}); el.dispatchEvent(new Event("change", { bubbles: true })); })()`);
  await ui.type(find.label("Cổng"), String(endpoint.port), "ô Cổng");
  await ui.waitFor(`!!(${find.text("button", "Lưu thay đổi")})`, "nút Lưu thay đổi xuất hiện khi có chỉnh sửa");
  check("Cài đặt: nút Lưu thay đổi chỉ hiện sau khi chỉnh sửa", true);
  await shot("03-settings-dirty");
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  await waitToast("Đã lưu thay đổi");
  await ui.waitFor(`!(${find.text("button", "Lưu thay đổi")})`, "nút Lưu thay đổi ẩn sau khi lưu");
  const saved = (await ctl("snapshot")).snapshot.status.settings;
  check("địa chỉ LAN và cổng đã chọn được lưu vào service", saved.listen_address === endpoint.host && saved.port === endpoint.port, js(saved));
}

async function stepStartAndCopy() {
  await nav("Tổng quan", "Máy chủ");
  const planned = await ui.evaluate(`document.querySelector(".connection-address")?.innerText ?? ""`);
  check("khi máy chủ tắt, Tổng quan cho biết địa chỉ sẽ lắng nghe", planned.includes(`${endpoint.host}:${endpoint.port}`), planned);
  await startListenerFromUi();
  const address = await ui.evaluate(`document.querySelector(".address")?.textContent`);
  check("bật máy chủ từ giao diện: hiện địa chỉ SFTP thực tế đang lắng nghe", address === `sftp://${endpoint.host}:${endpoint.port}`, address);

  const probe = spawn("powershell.exe", ["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File", path.join(ROOT, "scripts", "ui", "clipboard_probe.ps1"), "-Expect", address],
    { stdio: ["pipe", "pipe", "ignore"], windowsHide: true });
  let probeOutput = "";
  probe.stdout.setEncoding("utf8").on("data", (chunk) => (probeOutput += chunk));
  const probeDone = new Promise((resolve) => probe.on("exit", resolve));
  for (let attempt = 0; attempt < 100 && !probeOutput.includes("READY"); attempt++) await sleep(100);
  await ui.click(find.aria("Sao chép địa chỉ kết nối"), "nút sao chép địa chỉ");
  await waitToast("Đã sao chép địa chỉ kết nối");
  probe.stdin.end("check\n");
  await probeDone;
  check("nút sao chép đưa đúng địa chỉ vào clipboard của Windows và báo đã sao chép", probeOutput.includes("MATCH"), probeOutput.replace("READY", "").trim());

  await ui.click(find.text("button", "Chi tiết kết nối và fingerprint"), "mở chi tiết kết nối");
  const shown = await ui.waitFor(`document.querySelector(".details code")?.textContent`, "fingerprint trong chi tiết");
  const scan = (await run(path.join(OPENSSH, "ssh-keyscan.exe"), ["-p", String(endpoint.port), "-t", "ed25519", endpoint.host], { encoding: "utf8", windowsHide: true })).stdout;
  const blob = scan.trim().split(/\s+/)[2] ?? "";
  const seen = `SHA256:${createHash("sha256").update(Buffer.from(blob, "base64")).digest("base64").replace(/=+$/, "")}`;
  check("fingerprint SHA-256 trên dashboard trùng với host key mà máy khách nhận được", shown === seen, `${shown} vs ${seen}`);
  await shot("04-overview-running");
}

// Tường lửa và đường vào từ Internet. Mạng của mỗi máy một khác, nên giao diện được đối chiếu
// với những gì dòng lệnh của service báo trên chính máy đang chạy kiểm thử.
async function stepNetworkAccess() {
  const firewall = JSON.parse((await run(SERVICE, ["firewall", "status"])).stdout);
  const blocked = firewall.blocked_networks ?? [];
  const card = (title) => `[...document.querySelectorAll(".card.group")].find((c) => c.querySelector(".group-title")?.textContent === ${js(title)})`;
  const button = (scope, text) => `[...(${scope}).querySelectorAll("button")].find((b) => b.textContent === ${js(text)})`;

  await nav("Cài đặt", "Cài đặt");
  const wall = card("Tường lửa Windows");
  const badge = { none: "Chưa cho phép", lan: "Đã cho phép mạng LAN", any: "Đã cho phép mọi mạng" }[firewall.scope];
  await ui.waitFor(`(${wall})?.querySelector(".badge")?.textContent === ${js(badge)}`, `nhãn tường lửa “${badge}”`);
  check("Cài đặt: trạng thái tường lửa khớp với `firewall status`", true, firewall.scope);
  const warned = await exists(`(${wall}).querySelector(".notice")`);
  check("Cài đặt: cảnh báo mạng Công cộng khớp với `firewall status`", warned === blocked.length > 0, js({ blocked, warned }));
  if (firewall.scope !== "any") {
    // Bước cho phép cần quyền quản trị; ở đây chỉ kiểm hộp thoại xác nhận và việc hủy.
    await ui.click(button(wall, "Cho phép mọi mạng"), "nút Cho phép mọi mạng");
    await ui.waitFor(`document.querySelector("dialog[open] h2")?.textContent === "Cho phép kết nối từ mọi mạng?"`, "hộp thoại xác nhận mở cho mọi mạng");
    await ui.click(button(`document.querySelector("dialog[open]")`, "Hủy"), "nút Hủy");
    await ui.waitFor(`!document.querySelector("dialog[open]")`, "hộp thoại xác nhận đóng");
    const after = JSON.parse((await run(SERVICE, ["firewall", "status"])).stdout);
    check("Cho phép mọi mạng: hủy ở hộp thoại xác nhận thì quy tắc không đổi", after.scope === firewall.scope, after.scope);
  }

  const internet = card("Kết nối từ Internet");
  await ui.waitFor(`(${internet})?.querySelector(".badge")?.textContent === "Chưa kiểm tra"`, "thẻ Kết nối từ Internet ở trạng thái chưa kiểm tra");
  await ui.click(button(internet, "Kiểm tra"), "nút Kiểm tra");
  const label = await ui.waitFor(`(() => { const text = (${internet}).querySelector(".badge")?.textContent; return text && text !== "Chưa kiểm tra" ? text : null; })()`, "kết quả kiểm tra kết nối từ Internet");
  const port = (await ctl("snapshot")).snapshot.status.settings.port;
  const expected = JSON.parse((await run(SERVICE, ["internet", "status", "--port", String(port)])).stdout);
  const expectedLabel = expected.reach !== "public" ? "Chưa kết nối được từ xa" : expected.port_open ? `Router đang mở cổng ${port}` : `Router chưa mở cổng ${port}`;
  check("Kết nối từ Internet: kết quả khớp với `internet status`", label === expectedLabel, js({ label, reach: expected.reach }));
  const explained = await exists(`(${internet}).querySelector(".notice")`);
  check("Kết nối từ Internet: có lời giải thích khi không kết nối được từ xa", explained === (expected.reach !== "public"), expected.reach);
  await shot("04a-network-access");

  await nav("Tổng quan", "Máy chủ");
  // Tổng quan hỏi trạng thái tường lửa sau khi hiện ra, nên cảnh báo tới trễ một nhịp.
  const publicNotice = `[...document.querySelectorAll(".notice")].find((n) => n.textContent.includes("là mạng Công cộng"))`;
  if (blocked.length > 0) await ui.waitFor(`!!(${publicNotice})`, "cảnh báo mạng Công cộng trên Tổng quan");
  else await sleep(1500);
  const overviewWarned = await exists(publicNotice);
  check("Tổng quan: cảnh báo mạng Công cộng khớp với `firewall status`", overviewWarned === blocked.length > 0, js({ blocked, overviewWarned }));
}

async function stepClientTransfers() {
  writeFileSync(path.join(CLIENT, VN_NAME), "Trường Sơn Đông, Trường Sơn Tây – nội dung có dấu.\n", "utf8");
  writeFileSync(path.join(CLIENT, "du-lieu.bin"), randomBytes(20 * MB));
  writeFileSync(path.join(SHARE.kho, "tồn kho.txt"), "hàng tồn", "utf8");
  writeFileSync(path.join(SHARE.kho, "lớn.bin"), randomBytes(24 * MB));

  const first = await sftp("ketoan", ['mkdir "Thư mục dự án"', `put "${VN_NAME}" "Thư mục dự án/${VN_NAME}"`, 'ls "Thư mục dự án"', `get "Thư mục dự án/${VN_NAME}" tai-ve.txt`]).done;
  const uploaded = path.join(SHARE.ketoan, "Thư mục dự án", VN_NAME);
  check("tài khoản Đọc/Ghi: tạo thư mục, tải lên, duyệt và tải xuống tệp tên tiếng Việt (SHA-256 khớp)",
    first.code === 0 && first.output.includes(VN_NAME) && existsSync(uploaded) && sha256(uploaded) === sha256(path.join(CLIENT, VN_NAME))
      && sha256(path.join(CLIENT, "tai-ve.txt")) === sha256(path.join(CLIENT, VN_NAME)), first.output);

  const second = await sftp("kho", ['get "tồn kho.txt" kho.txt', `put "${VN_NAME}" cam.txt`, "mkdir cam", 'rm "tồn kho.txt"', "ls /"]).done;
  check("tài khoản Chỉ đọc: tải xuống được, bị chặn tải lên/tạo thư mục/xóa, và chỉ thấy thư mục của mình",
    existsSync(path.join(CLIENT, "kho.txt")) && (second.output.match(/ermission denied/g) ?? []).length >= 3
      && js(readdirSync(SHARE.kho).sort()) === js(["lớn.bin", "tồn kho.txt"]) && !second.output.includes("Thư mục dự án"), second.output);

  const wrong = await sftp("ketoan", ["pwd"], { password: "sai-mat-khau-1" }).done;
  check("sai mật khẩu thì không đăng nhập được", wrong.code !== 0 && !wrong.output.includes("Remote working directory"), wrong.output);
}

async function stepLiveProgress() {
  await nav("Tổng quan", "Máy chủ");
  const download = sftp("kho", ['get "lớn.bin" tai-xuong.bin'], { limit: 16000 });
  const upload = sftp("ketoan", ['put du-lieu.bin "tải lên.bin"'], { limit: 12000 });
  const down = await waitRow("lớn.bin");
  const up = await waitRow("tải lên.bin");
  check("Tổng quan: tệp đang tải xuống hiện tên, tài khoản, chiều, phần trăm trên tổng kích thước và tốc độ",
    down[1] === "kho" && down[2] === "Tải xuống" && /^\d+% · .+ \/ 24,0 MB$/.test(down[3]), js(down));
  check("Tổng quan: tệp đang tải lên (không rõ tổng kích thước) chỉ hiện số byte đã truyền",
    up[1] === "ketoan" && up[2] === "Tải lên" && /đã truyền$/.test(up[3]) && !up[3].includes("%"), js(up));
  const speeds = await ui.waitFor(`(() => { const cells = [...document.querySelectorAll(".table tbody tr")].map((tr) => tr.cells[4]?.innerText ?? ""); return cells.length === 2 && cells.every((text) => /\\/s$/.test(text)) ? cells : null; })()`, "tốc độ của cả hai tệp");
  check("Tổng quan: tốc độ truyền cập nhật theo thời gian thực", speeds.length === 2, js(speeds));
  check("thanh điều hướng báo số tệp đang truyền", (await ui.evaluate(`document.querySelector(".nav-count")?.textContent`)) === "2");
  await shot("05-overview-transferring");
  const percentOf = async () => Number((await waitRow("lớn.bin"))[3].split("%")[0]);
  const earlier = await percentOf();
  await sleep(2000);
  const later = await percentOf().catch(() => 100);
  check("tiến độ tăng dần trong lúc truyền", later > earlier, `${earlier}% -> ${later}%`);
  const [downDone, upDone] = await Promise.all([download.done, upload.done]);
  check("hai tệp truyền đồng thời đều nguyên vẹn (SHA-256)",
    downDone.code === 0 && upDone.code === 0 && sha256(path.join(CLIENT, "tai-xuong.bin")) === sha256(path.join(SHARE.kho, "lớn.bin"))
      && sha256(path.join(SHARE.ketoan, "tải lên.bin")) === sha256(path.join(CLIENT, "du-lieu.bin")), downDone.output + upDone.output);
  await ui.waitFor(`document.querySelectorAll(".table tbody tr").length === 0`, "bảng Đang truyền trống sau khi xong");

  await nav("Truyền tệp", "Truyền tệp");
  await ui.click(find.text("button", "Lịch sử"), "tab Lịch sử");
  const done = await waitRow("lớn.bin");
  check("Lịch sử: lượt truyền ghi tài khoản, chiều, dung lượng, tốc độ, thời điểm và trạng thái Thành công",
    done[1] === "kho" && done[2] === "Tải xuống" && done[3] === "24,0 MB" && /\/s$/.test(done[4]) && done[6] === "Thành công", js(done));
  await ui.click(rowOf("lớn.bin"), "dòng lịch sử");
  const detail = await ui.waitFor(`document.querySelector(".detail-row")?.innerText`, "chi tiết kỹ thuật của dòng");
  check("Lịch sử: chọn một dòng mới mở chi tiết kỹ thuật (đường dẫn thật, máy khách, thời gian)",
    detail.includes(path.join(SHARE.kho, "lớn.bin")) && detail.includes(endpoint.host), detail);
  await shot("06-transfers-history");
}

async function stepFtp() {
  if (!existsSync(CURL)) {
    check("FTP/FTPS qua giao diện (cần curl.exe của Windows)", false, `không thấy ${CURL}`);
    return;
  }
  // Bật FTP khi máy chủ đang chạy.
  await nav("Cài đặt", "Cài đặt");
  const ftpBadgeText = `[...document.querySelectorAll("fieldset")].find((el) => el.querySelector("legend")?.textContent === "FTP và FTPS")?.querySelector(".badge")?.textContent`;
  const ftpBadge = () => ui.evaluate(`${ftpBadgeText} ?? ""`);
  check("Cài đặt: FTP tắt theo mặc định và các ô cổng FTP chưa hiện", (await ftpBadge()) === "Đang tắt" && !(await exists(find.label("Cổng FTP"))));
  endpoint.ftpPort = await freePort(endpoint.host);
  await setSelect(find.label("Máy chủ FTP"), "tls_optional");
  await ui.waitFor(`!!(${find.label("Cổng FTP")})`, "ô Cổng FTP hiện sau khi bật FTP");
  const warned = await ui.evaluate(`[...document.querySelectorAll(".impact")].some((el) => el.textContent.includes("không mã hóa"))`);
  await ui.type(find.label("Cổng FTP"), String(endpoint.ftpPort), "ô Cổng FTP");
  await shot("06a-settings-ftp");
  await saveSettings();
  await ui.waitFor(`${ftpBadgeText} === ${js(`Đang chạy tại ${endpoint.host}:${endpoint.ftpPort}`)}`, "FTP đang chạy tại cổng đã chọn");
  const status = (await ctl("snapshot")).snapshot.status;
  check("bật FTP trong Cài đặt khi máy chủ đang chạy: có cảnh báo về kết nối không mã hóa, cổng FTP mở ngay, SFTP vẫn chạy",
    warned && status.ftp.state === "running" && status.ftp.port === endpoint.ftpPort && status.listener.state === "running" && status.listener.port === endpoint.port, js(status.ftp));

  // Tổng quan hiện địa chỉ FTP và fingerprint chứng chỉ.
  await nav("Tổng quan", "Máy chủ");
  const addresses = await ui.waitFor(`(() => { const list = [...document.querySelectorAll(".address")].map((el) => el.textContent); return list.length === 2 ? list : null; })()`, "địa chỉ SFTP và FTP trên Tổng quan");
  if (!(await exists(find.css(".aside .details")))) await ui.click(find.css(".disclosure"), "Chi tiết kết nối và fingerprint");
  const details = await ui.waitFor(`document.querySelector(".aside .details")?.innerText`, "chi tiết kết nối");
  check("Tổng quan: hiện địa chỉ FTP đang lắng nghe và fingerprint chứng chỉ FTPS của service",
    addresses[1] === `ftp://${endpoint.host}:${endpoint.ftpPort}` && details.includes(status.ftp.certificate.fingerprint_sha256), `${js(addresses)} ${details}`);
  await shot("06b-overview-ftp");

  // Truyền tệp thật: tải lên qua FTPS, tải xuống qua FTP không mã hóa.
  const up = await curl("ketoan", ["-T", "du-lieu.bin", ftpUrl("ftps tải lên.bin")], { tls: true });
  const down = await curl("kho", ["-o", "ftp-tai-xuong.bin", ftpUrl("lớn.bin")]);
  const denied = await curl("kho", ["-T", "du-lieu.bin", ftpUrl("cấm.bin")]);
  check("máy khách curl truyền tệp thật qua FTPS và FTP theo đúng quyền, SHA-256 khớp",
    up.code === 0 && down.code === 0 && denied.code !== 0 && !existsSync(path.join(SHARE.kho, "cấm.bin"))
      && sha256(path.join(SHARE.ketoan, "ftps tải lên.bin")) === sha256(path.join(CLIENT, "du-lieu.bin"))
      && sha256(path.join(CLIENT, "ftp-tai-xuong.bin")) === sha256(path.join(SHARE.kho, "lớn.bin")), `${up.output} | ${down.output} | ${denied.output}`);

  await nav("Truyền tệp", "Truyền tệp");
  await ui.click(find.text("button", "Lịch sử"), "tab Lịch sử");
  await waitRow("ftps tải lên.bin");
  await ui.click(rowOf("ftps tải lên.bin"), "dòng lịch sử của tệp tải lên qua FTPS");
  const detail = await ui.waitFor(`document.querySelector(".detail-row")?.innerText`, "chi tiết của lượt truyền FTPS");
  check("Lịch sử: chi tiết lượt truyền ghi đúng giao thức FTPS", /Giao thức\s+FTPS/.test(detail), detail);

  // Cổng FTP bị chiếm khi đổi cổng: báo lỗi, không lưu, cổng cũ vẫn chạy.
  await nav("Cài đặt", "Cài đặt");
  const blocker = net.createServer();
  await new Promise((resolve) => blocker.listen({ host: endpoint.host, port: 0, exclusive: true }, resolve));
  await ui.type(find.label("Cổng FTP"), String(blocker.address().port), "ô Cổng FTP");
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  const notice = await ui.waitFor(`[...document.querySelectorAll(".notice-bad")].map((el) => el.textContent).find((text) => text.startsWith("Cổng FTP:"))`, "thông báo cổng FTP bị chiếm");
  await new Promise((resolve) => blocker.close(resolve));
  const kept = (await ctl("snapshot")).snapshot.status;
  check("đổi cổng FTP sang cổng đang bị chiếm: báo rõ là cổng FTP và ai đang giữ, cổng cũ vẫn chạy, cấu hình không đổi",
    notice.includes("đang được chương trình khác sử dụng") && notice.includes("PID") && kept.ftp.state === "running" && kept.ftp.port === endpoint.ftpPort && kept.settings.ftp_port === endpoint.ftpPort, notice);
  await ui.click(find.text("button", "Hoàn tác"), "nút Hoàn tác");

  // Bắt buộc TLS: FTP không mã hóa bị từ chối, FTPS vẫn chạy.
  await setSelect(find.label("Máy chủ FTP"), "tls_required");
  await saveSettings();
  const plain = await curl("ketoan", ["--list-only", ftpUrl()]);
  const secure = await curl("ketoan", ["--list-only", ftpUrl()], { tls: true });
  check("chế độ FTPS bắt buộc TLS: đăng nhập FTP không mã hóa bị từ chối, FTPS vẫn liệt kê được",
    plain.code !== 0 && secure.code === 0 && secure.output.includes("ftps tải lên.bin"), `${plain.output} | ${secure.output}`);
  await setSelect(find.label("Máy chủ FTP"), "tls_optional");
  await saveSettings();
}

async function stepSessions() {
  const slow = sftp("kho", ['get "lớn.bin" phien.bin'], { limit: 2400 });
  await nav("Truyền tệp", "Truyền tệp");
  await ui.click(`[...document.querySelectorAll(".tab")].find((el) => el.textContent.trim().startsWith("Phiên"))`, "tab Phiên");
  const row = await ui.waitFor(`(() => { const all = [...document.querySelectorAll(".table tbody tr")].map((tr) => [...tr.cells].map((td) => td.textContent.trim().replace(/\\s+/g, " "))); return all.find((cells) => cells[1] === "kho" && cells[4] === "1 tệp") ?? null; })()`, "phiên của kho đang truyền 1 tệp");
  check("tab Phiên: liệt kê phiên đang kết nối với địa chỉ máy khách, tài khoản, giao thức và số tệp đang truyền",
    row[0].startsWith(endpoint.host) && row[2] === "SFTP" && row[0].includes("OpenSSH"), js(row));
  await ui.click(`document.querySelector('[aria-label^="Ngắt phiên"][aria-label$="của kho"]')`, "nút ngắt phiên của kho");
  await waitDialog(true);
  const text = await dialogText();
  await shot("06c-kick-session");
  await ui.click(find.text("button", "Ngắt phiên"), "nút xác nhận ngắt phiên");
  await waitDialog(false);
  await ui.waitFor(`![...document.querySelectorAll(".table tbody tr")].some((tr) => tr.cells[1]?.textContent.trim() === "kho")`, "phiên của kho biến mất khỏi danh sách");
  const result = await slow.done;
  const entry = (await ctl("history", "--limit", "5")).entries.find((item) => item.path === "/lớn.bin") ?? {};
  check("ngắt một phiên từ giao diện: hộp thoại nêu số tệp bị ảnh hưởng, máy khách bị ngắt, lịch sử ghi lý do quản trị viên ngắt",
    text.includes("1 tệp") && result.code !== 0 && entry.status === "interrupted" && entry.reason_code === "admin_disconnected", `${text} | ${js(entry)}`);
}

/** OpenSSH sftp chỉ được dùng đúng một khóa riêng, không hỏi mật khẩu. */
async function sftpWithKey(user, key) {
  const batch = path.join(WORK, "key-batch.txt");
  writeFileSync(batch, "pwd\n");
  const args = ["-P", String(endpoint.port), "-i", key, "-b", batch, "-o", "IdentitiesOnly=yes", "-o", "IdentityAgent=none",
    "-o", "PreferredAuthentications=publickey", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=NUL", "-o", "LogLevel=ERROR", `${user}@${endpoint.host}`];
  try {
    const { stdout, stderr } = await run(path.join(OPENSSH, "sftp.exe"), args, { windowsHide: true, encoding: "utf8" });
    return { code: 0, output: `${stdout}${stderr}`.trim() };
  } catch (error) {
    return { code: error.code ?? 1, output: `${error.stdout ?? ""}${error.stderr ?? ""}`.trim() };
  }
}

async function stepSshKeys() {
  const keygen = path.join(OPENSSH, "ssh-keygen.exe");
  const key = path.join(WORK, "id_e2e");
  await run(keygen, ["-q", "-t", "ed25519", "-N", "", "-C", "e2e@kiem-thu", "-f", key]);
  const fingerprint = (await run(keygen, ["-lf", `${key}.pub`], { encoding: "utf8" })).stdout.split(" ")[1];
  const addKey = async (text) => {
    await ui.type(find.label("Thêm khóa công khai"), text, "ô Thêm khóa công khai");
    await ui.click(find.text("button", "Thêm khóa"), "nút Thêm khóa");
  };
  const fieldError = () => ui.waitFor(`document.querySelector("dialog[open] .field-error")?.textContent`, "lỗi tại ô nhập khóa");

  await nav("Tài khoản", "Tài khoản");
  await ui.click(find.aria("Khóa SSH của ketoan"), "nút Khóa SSH của ketoan");
  await waitDialog(true);
  const empty = await dialogText();
  await addKey("đây không phải khóa");
  const invalid = await fieldError();
  await addKey(readFileSync(key, "utf8"));
  const isPrivate = await ui.waitFor(`(() => { const text = document.querySelector("dialog[open] .field-error")?.textContent ?? ""; return text.includes("khóa riêng") ? text : null; })()`, "lỗi dán nhầm khóa riêng");
  check("Khóa SSH: hộp thoại báo chưa có khóa; chuỗi không phải khóa và khóa riêng dán nhầm đều bị từ chối ngay tại ô nhập",
    empty.includes("Chưa có khóa nào") && invalid.includes("không phải khóa công khai SSH hợp lệ") && isPrivate.includes("Chỉ dán khóa công khai"), `${empty} | ${invalid} | ${isPrivate}`);

  await addKey(readFileSync(`${key}.pub`, "utf8").trim());
  await waitToast("Đã thêm khóa SSH cho ketoan");
  const listed = await ui.waitFor(`document.querySelector("dialog[open] .key-item")?.innerText`, "khóa hiện trong danh sách");
  await shot("06d-ssh-keys");
  const login = await sftpWithKey("ketoan", key);
  const other = await sftpWithKey("kho", key);
  check("Khóa SSH: khóa dán vào hiện đúng fingerprint mà ssh-keygen báo; OpenSSH đăng nhập bằng khóa đó không cần mật khẩu, còn tài khoản khác thì không vào được",
    listed.includes(fingerprint) && listed.includes("Ed25519") && listed.includes("e2e@kiem-thu") && login.code === 0 && other.code !== 0, `${listed} | ${login.output} | ${other.output}`);

  await ui.click(`document.querySelector('dialog[open] [aria-label^="Gỡ khóa"]')`, "nút gỡ khóa");
  await waitToast("Đã gỡ khóa");
  await ui.waitFor(`!document.querySelector("dialog[open] .key-item")`, "danh sách khóa trống sau khi gỡ");
  const after = await sftpWithKey("ketoan", key);
  check("Khóa SSH: gỡ khóa trong giao diện thì khóa đó không đăng nhập được nữa", after.code !== 0, after.output);
  await ui.click(find.text("button", "Đóng"), "nút Đóng");
  await waitDialog(false);
}

async function stepBlockedAddress() {
  // Đăng nhập sai liên tiếp từ cùng một địa chỉ cho tới khi địa chỉ bị khóa (mặc định 5 lần).
  let wrong = 0;
  for (; wrong < 8 && (await ctl("snapshot")).snapshot.live.blocked.length === 0; wrong++) {
    await sftp("ketoan", ["pwd"], { password: "sai-mat-khau-e2e" }).done;
  }
  const refused = await sftp("ketoan", ["pwd"]).done;
  await nav("Tổng quan", "Máy chủ");
  const warned = await ui.waitFor(`[...document.querySelectorAll(".aside .notice")].map((el) => el.textContent).find((text) => text.includes("địa chỉ đang bị khóa"))`, "cảnh báo địa chỉ bị khóa trên Tổng quan");
  await nav("Cài đặt", "Cài đặt");
  const row = await ui.waitFor(`document.querySelector(".blocked .row-between")?.innerText`, "địa chỉ bị khóa hiện trong Cài đặt");
  await shot("06e-blocked-address");
  check("địa chỉ đăng nhập sai quá nhiều lần bị khóa: mật khẩu đúng cũng bị từ chối, Tổng quan cảnh báo, và địa chỉ đó hiện trong Cài đặt kèm thời gian còn lại",
    wrong === 5 && refused.code !== 0 && warned.startsWith("1 địa chỉ") && row.includes(endpoint.host) && /còn \d+ phút/.test(row), `sai ${wrong} lần | ${row} | ${refused.output}`);
  await ui.click(find.css(".blocked .btn"), "nút Mở khóa");
  await waitToast(`Đã mở khóa ${endpoint.host}`);
  await ui.waitFor(`!document.querySelector(".blocked")`, "danh sách địa chỉ bị khóa biến mất");
  const allowed = await sftp("ketoan", ["pwd"]).done;
  check("mở khóa địa chỉ từ giao diện: đăng nhập lại được ngay", allowed.code === 0, allowed.output);
}

async function stepCloseAndReopen() {
  await nav("Tổng quan", "Máy chủ");
  const upload = sftp("ketoan", ['put du-lieu.bin "đóng mở.bin"'], { limit: 5000 });
  await waitRow("đóng mở.bin");
  const before = (await ctl("snapshot")).snapshot.live.transfers[0]?.bytes ?? 0;
  check("đóng cửa sổ desktop khi đang truyền: ứng dụng thoát bình thường", await closeDesktop());
  await sleep(2500);
  const during = (await ctl("snapshot")).snapshot;
  check("desktop đã đóng: service vẫn lắng nghe và tệp vẫn được truyền tiếp",
    during.status.listener.state === "running" && during.live.transfers.length === 1 && during.live.transfers[0].bytes > before,
    `${before} -> ${js(during.live.transfers.map((t) => t.bytes))}`);
  await startDesktop();
  const row = await waitRow("đóng mở.bin", 40000);
  check("mở lại desktop: thấy ngay phiên đang truyền với tiến độ hiện tại", row[1] === "ketoan" && /đã truyền$/.test(row[3]), js(row));
  await shot("07-reopened-during-transfer");
  const result = await upload.done;
  check("tệp truyền xuyên qua lần đóng/mở desktop vẫn nguyên vẹn (SHA-256)",
    result.code === 0 && sha256(path.join(SHARE.ketoan, "đóng mở.bin")) === sha256(path.join(CLIENT, "du-lieu.bin")), result.output);
}

async function stepStopModes() {
  const download = sftp("kho", ['get "lớn.bin" doi.bin'], { limit: 12000 });
  await waitRow("lớn.bin");
  await ui.click(find.text("button", "Dừng máy chủ"), "nút Dừng máy chủ");
  await waitDialog(true);
  const text = await dialogText();
  check("dừng máy chủ khi đang truyền: hộp thoại nêu số tệp, số phiên bị ảnh hưởng và hai lựa chọn",
    text.includes("1 tệp") && text.includes("1 phiên") && (await exists(find.text("button", "Đợi hoàn tất"))) && (await exists(find.text("button", "Dừng ngay"))), text);
  await shot("08-stop-dialog");
  await ui.click(find.text("button", "Đợi hoàn tất"), "nút Đợi hoàn tất");
  await waitBadge("Đang đợi các phiên hoàn tất");
  const waiting = await ui.evaluate(`document.querySelector(".connection-address")?.innerText ?? ""`);
  const refused = await sftp("ketoan", ["pwd"]).done;
  check("Đợi hoàn tất: ngừng nhận kết nối mới và báo số tệp còn đang truyền",
    refused.code !== 0 && waiting.includes("Còn 1 tệp đang truyền trên 1 phiên"), `${waiting} | ${refused.output}`);
  const finished = await download.done;
  await waitBadge("Đang tắt", 40000);
  check("Đợi hoàn tất: tệp đang truyền chạy tới khi xong rồi máy chủ mới tắt",
    // Máy chủ ngắt phiên ngay khi tệp truyền xong nên máy khách có thể thoát với mã khác 0; điều cần giữ là tệp nguyên vẹn.
    sha256(path.join(CLIENT, "doi.bin")) === sha256(path.join(SHARE.kho, "lớn.bin")), `mã thoát ${finished.code}: ${finished.output}`);

  await startListenerFromUi();
  const upload = sftp("ketoan", ['put du-lieu.bin "dừng ngay.bin"'], { limit: 5000 });
  await waitRow("dừng ngay.bin");
  await sleep(1500);
  await ui.click(find.text("button", "Dừng máy chủ"), "nút Dừng máy chủ");
  await waitDialog(true);
  await ui.click(find.text("button", "Dừng ngay"), "nút Dừng ngay");
  await waitBadge("Đang tắt");
  const cut = await upload.done;
  const pendingNote = await ui.waitFor(`(() => { const text = document.querySelector(".section-head .muted")?.textContent ?? ""; return text.includes("tải dở") ? text : null; })()`, "ghi chú tệp tải dở");
  check("Dừng ngay: phiên bị ngắt lập tức, phần đã tải lên được giữ để tiếp tục",
    cut.code !== 0 && pendingNote.includes("1 tệp tải dở chờ tiếp tục") && !existsSync(path.join(SHARE.ketoan, "dừng ngay.bin")), `${pendingNote} | ${cut.output}`);
  await nav("Truyền tệp", "Truyền tệp");
  await ui.click(find.text("button", "Lịch sử"), "tab Lịch sử");
  const interrupted = await waitRow("dừng ngay.bin");
  await ui.click(rowOf("dừng ngay.bin"), "dòng bị ngắt");
  const reason = await ui.waitFor(`document.querySelector(".detail-row")?.innerText`, "lý do bị ngắt");
  check("Lịch sử phân biệt trạng thái Bị ngắt và nêu lý do đọc được",
    interrupted[6] === "Bị ngắt" && reason.includes("Máy chủ được quản trị viên dừng."), `${js(interrupted)} | ${reason}`);
  await shot("09-history-interrupted");

  await nav("Tổng quan", "Máy chủ");
  await startListenerFromUi();
  const resumed = await sftp("ketoan", ['reput du-lieu.bin "dừng ngay.bin"']).done;
  check("máy khách tiếp tục (reput) tệp tải dở sau khi máy chủ bật lại, SHA-256 khớp",
    resumed.code === 0 && sha256(path.join(SHARE.ketoan, "dừng ngay.bin")) === sha256(path.join(CLIENT, "du-lieu.bin")), resumed.output);
}

async function stepAccountActions() {
  const download = sftp("kho", ['get "lớn.bin" cat.bin'], { limit: 6000 });
  await nav("Tài khoản", "Tài khoản");
  await ui.waitFor(`(${rowOf("kho")})?.innerText.includes("1 phiên đang mở")`, "tài khoản kho có phiên đang mở");
  // Đợi tới khi tệp thật sự đang được truyền (không chỉ mới đăng nhập) rồi mới thao tác.
  await ui.waitFor(`document.querySelector(".nav-count")?.textContent === "1"`, "tệp của kho đang được truyền");
  await ui.click(find.aria("Bật hoặc tắt tài khoản kho"), "công tắc tài khoản kho");
  await waitDialog(true);
  const text = await dialogText();
  check("vô hiệu hóa tài khoản đang có phiên: hộp thoại nêu rõ phiên và tệp bị ảnh hưởng",
    text.includes("1 phiên đang mở sẽ bị ngắt ngay") && text.includes("1 tệp đang truyền bị dừng"), text);
  await shot("10-disable-account-dialog");
  await ui.click(find.text("button", "Vô hiệu hóa"), "nút Vô hiệu hóa");
  await waitToast("Đã vô hiệu hóa kho");
  const cut = await download.done;
  const denied = await sftp("kho", ["pwd"]).done;
  const disabledRow = await waitRow("kho");
  check("vô hiệu hóa áp dụng thật ở backend: phiên bị ngắt và tài khoản không đăng nhập lại được",
    cut.code !== 0 && denied.code !== 0 && disabledRow[3] === "Vô hiệu hóa", `${js(disabledRow)} | ${denied.output}`);
  await ui.click(find.aria("Bật hoặc tắt tài khoản kho"), "công tắc tài khoản kho");
  await waitToast("Đã bật kho");

  await ui.click(find.aria("Đặt lại mật khẩu kho"), "nút đặt lại mật khẩu");
  await waitDialog(true);
  await ui.type(find.label("Mật khẩu mới"), "MatKhau-Moi-2025", "ô Mật khẩu mới");
  await ui.click(find.text("button", "Đặt lại mật khẩu"), "nút xác nhận đặt lại mật khẩu");
  await waitToast("Đã đặt lại mật khẩu");
  const oldPassword = await sftp("kho", ["pwd"]).done;
  PASSWORDS.kho = "MatKhau-Moi-2025";
  const newPassword = await sftp("kho", ["pwd"]).done;
  check("đặt lại mật khẩu: mật khẩu cũ bị từ chối, mật khẩu mới đăng nhập được", oldPassword.code !== 0 && newPassword.code === 0, newPassword.output);

  await ui.click(find.aria("Chỉnh quyền và thư mục của kho"), "nút chỉnh quyền");
  await waitDialog(true);
  await ui.click(find.text("button", "Đọc/Ghi"), "quyền Đọc/Ghi");
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  await waitDialog(false);
  const write = await sftp("kho", [`put "${VN_NAME}" "được ghi.txt"`]).done;
  check("chỉnh quyền lên Đọc/Ghi có hiệu lực ngay cho lần kết nối sau", write.code === 0 && existsSync(path.join(SHARE.kho, "được ghi.txt")), write.output);
}

async function stepAccountLimits() {
  const limitsOf = () => ui.evaluate(`(${rowOf("kho")})?.querySelector(".account-limits")?.textContent ?? ""`);
  const openLimits = async () => {
    await ui.click(find.aria("Chỉnh quyền và thư mục của kho"), "nút chỉnh tài khoản kho");
    await waitDialog(true);
    if (!(await ui.evaluate(`document.querySelector("dialog[open] details.limits:not(.mounts)").open`))) {
      await ui.click(`document.querySelector("dialog[open] details.limits:not(.mounts) > summary")`, "mục Giới hạn");
    }
    await ui.waitFor(`!!(${find.label("Địa chỉ được phép")})`, "các ô giới hạn");
  };
  const save = async () => {
    await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
    await waitDialog(false);
  };
  await nav("Tài khoản", "Tài khoản");

  // Địa chỉ được phép.
  await openLimits();
  await ui.type(find.label("Địa chỉ được phép"), "10.0.0.0/8, van-phong", "ô Địa chỉ được phép");
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  const bad = await ui.waitFor(`document.querySelector("dialog[open] .field-error")?.textContent`, "lỗi danh sách địa chỉ");
  await ui.type(find.label("Địa chỉ được phép"), "10.0.0.0/8", "ô Địa chỉ được phép");
  await save();
  const refused = await sftp("kho", ["pwd"]).done;
  check("Giới hạn: mục không phải địa chỉ IP bị báo lỗi ngay tại ô nhập; lưu danh sách không chứa địa chỉ của máy khách thì máy khách bị từ chối dù đúng mật khẩu",
    bad.includes("“van-phong” không phải địa chỉ IP") && refused.code !== 0, `${bad} | ${refused.output}`);

  // Thêm địa chỉ của máy khách và giới hạn tốc độ tải xuống.
  writeFileSync(path.join(SHARE.kho, "hai-mb.bin"), randomBytes(2 * 1024 * 1024));
  await openLimits();
  await ui.type(find.label("Địa chỉ được phép"), `10.0.0.0/8, ${endpoint.host}`, "ô Địa chỉ được phép");
  await ui.type(find.label("Tải xuống tối đa (KB/giây)"), "512", "ô Tải xuống tối đa");
  await shot("11a-account-limits");
  await save();
  const started = Date.now();
  const slow = await sftp("kho", ["get hai-mb.bin gioi-han.bin"]).done;
  const took = (Date.now() - started) / 1000;
  const summary = await limitsOf();
  check("Giới hạn: thêm địa chỉ của máy khách thì đăng nhập lại được; giới hạn 512 KB/giây làm lượt tải 2 MB mất hơn 3 giây; bảng tóm tắt các giới hạn đang áp dụng",
    slow.code === 0 && took >= 3 && took < 20 && sha256(path.join(CLIENT, "gioi-han.bin")) === sha256(path.join(SHARE.kho, "hai-mb.bin"))
      && summary.includes("Tải xuống ≤ 512 KB/s") && summary.includes("2 địa chỉ được phép"), `${took.toFixed(1)}s | ${summary} | ${slow.output}`);

  // Hạn mức dung lượng nhỏ hơn dung lượng thư mục đang có.
  await openLimits();
  await ui.type(find.label("Tải xuống tối đa (KB/giây)"), "", "ô Tải xuống tối đa");
  await ui.type(find.label("Hạn mức dung lượng"), "1", "ô Hạn mức dung lượng");
  await save();
  const over = await sftp("kho", [`put "${VN_NAME}" "vượt hạn mức.txt"`]).done;
  const used = await ui.waitFor(`(() => { const text = (${rowOf("kho")})?.querySelector(".account-limits")?.textContent ?? ""; return text.includes("Đã dùng") ? text : null; })()`, "dung lượng đã dùng trong bảng");
  check("Giới hạn: đặt hạn mức 1 MB cho thư mục đang chứa nhiều hơn thì tải lên bị từ chối; bảng hiện dung lượng đã dùng so với hạn mức",
    !existsSync(path.join(SHARE.kho, "vượt hạn mức.txt")) && /Đã dùng .+ \/ 1,00 MB/.test(used), `${used} | ${over.output}`);
  await shot("11b-accounts-with-limits");

  // Hạn dùng: đặt qua dòng lệnh để tới hạn sau vài giây, rồi bỏ hạn trong giao diện.
  await ctl("set-account", "kho", "--quota", "0", "--expires-in", "3s");
  await ui.waitFor(`(${rowOf("kho")})?.innerText.includes("Đã hết hạn")`, "nhãn Đã hết hạn của tài khoản kho", 20000);
  const expiredLogin = await sftp("kho", ["pwd"]).done;
  await openLimits();
  await ui.click(find.text("button", "Bỏ hạn"), "nút Bỏ hạn");
  await save();
  const back = await sftp("kho", ["pwd"]).done;
  check("Giới hạn: tài khoản tới hạn dùng hiện nhãn Đã hết hạn và không đăng nhập được; bỏ hạn trong giao diện thì đăng nhập lại được",
    expiredLogin.code !== 0 && back.code === 0 && !(await limitsOf()).includes("Hết hạn"), `${expiredLogin.output} | ${back.output}`);

  // Gỡ các giới hạn còn lại để các bước sau không bị ảnh hưởng.
  await ctl("set-account", "kho", "--allow-ip", "any");
  await ui.waitFor(`!(${rowOf("kho")})?.querySelector(".account-limits")`, "tài khoản kho không còn giới hạn nào");
}

async function stepExtraFolders() {
  const mountsOf = () => ui.evaluate(`(${rowOf("kho")})?.querySelector(".account-mounts")?.textContent ?? ""`);
  const openMounts = async () => {
    await ui.click(find.aria("Chỉnh quyền và thư mục của kho"), "nút chỉnh tài khoản kho");
    await waitDialog(true);
    const section = `document.querySelector("dialog[open] details.mounts")`;
    if (!(await ui.evaluate(`${section}.open`))) await ui.click(`${section}.querySelector("summary")`, "mục Thư mục bổ sung");
  };
  await nav("Tài khoản", "Tài khoản");

  // Thêm thư mục của tài khoản ketoan làm thư mục bổ sung, quyền đọc/ghi.
  await openMounts();
  await ui.click(find.text("button", "Thêm thư mục"), "nút Thêm thư mục");
  await ui.type(find.aria("Tên thư mục bổ sung 1"), "Dùng/chung", "ô tên thư mục bổ sung");
  await ui.type(find.aria("Đường dẫn của thư mục bổ sung 1"), SHARE.ketoan, "ô đường dẫn thư mục bổ sung");
  await setSelect(find.aria("Quyền của thư mục bổ sung 1"), "read_write");
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  const bad = await ui.waitFor(`document.querySelector("dialog[open] .mount-item .field-error")?.textContent`, "lỗi tên thư mục bổ sung");
  await ui.type(find.aria("Tên thư mục bổ sung 1"), "Dùng chung", "ô tên thư mục bổ sung");
  await shot("11d-extra-folders");
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  await waitDialog(false);
  const summary = await ui.waitFor(`(${rowOf("kho")})?.querySelector(".account-mounts")?.textContent`, "thư mục bổ sung trong bảng");
  const listed = await sftp("kho", ["ls -1", `put "${VN_NAME}" "Dùng chung/từ kho.txt"`]).done;
  check("Thư mục bổ sung: tên chứa dấu / bị báo lỗi ngay tại dòng đó; sau khi lưu, máy khách thấy thư mục mới ở / và tải lên được vào đó, tệp nằm trong thư mục Windows của nó",
    bad.includes("Tên thư mục không hợp lệ") && summary.includes("+1 thư mục: Dùng chung") && listed.output.includes("Dùng chung")
      && existsSync(path.join(SHARE.ketoan, "từ kho.txt")) && !existsSync(path.join(SHARE.kho, "Dùng chung")), `${bad} | ${summary} | ${listed.output}`);
  await nav("Thư mục", "Thư mục");
  const shared = (await pathRows()).find((row) => row.path === SHARE.ketoan);
  check("Thư mục bổ sung: trang Thư mục liệt kê cả tài khoản dùng thư mục này làm thư mục bổ sung", !!shared && shared.text.includes("ketoan") && shared.text.includes("kho"), js(shared));

  // Hạ quyền xuống Chỉ đọc rồi gỡ hẳn.
  await nav("Tài khoản", "Tài khoản");
  await openMounts();
  await setSelect(find.aria("Quyền của thư mục bổ sung 1"), "read_only");
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  await waitDialog(false);
  const readOnly = await sftp("kho", [`put "${VN_NAME}" "Dùng chung/không được.txt"`, `get "Dùng chung/từ kho.txt" doc-lai.txt`]).done;
  check("Thư mục bổ sung: đổi sang Chỉ đọc thì không tải lên được nữa nhưng vẫn tải xuống được",
    !existsSync(path.join(SHARE.ketoan, "không được.txt")) && existsSync(path.join(CLIENT, "doc-lai.txt")), readOnly.output);
  await openMounts();
  await ui.click(find.aria("Gỡ thư mục bổ sung 1"), "nút gỡ thư mục bổ sung");
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  await waitDialog(false);
  await ui.waitFor(`!(${rowOf("kho")})?.querySelector(".account-mounts")`, "tài khoản kho không còn thư mục bổ sung");
  const gone = await sftp("kho", ["ls -1"]).done;
  check("Thư mục bổ sung: gỡ xong thì thư mục biến mất khỏi / của máy khách, tệp trên đĩa vẫn còn",
    !gone.output.includes("Dùng chung") && existsSync(path.join(SHARE.ketoan, "từ kho.txt")) && (await mountsOf()) === "", gone.output);
}

/** Điền tên tệp vào hộp thoại mở/lưu tệp của Windows mà thao tác `trigger` sắp mở ra. */
async function withFileDialog(filePath, trigger) {
  const picker = run("powershell.exe", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path.join(ROOT, "scripts", "ui", "pick_file.ps1"),
    "-ProcessId", String(desktop.pid), "-Path", filePath], { encoding: "utf8", windowsHide: true }).catch((error) => ({ stdout: `${error.stdout ?? ""}${error.message}` }));
  await trigger();
  const output = (await picker).stdout;
  console.log(`  hộp thoại tệp: ${output.trim().split(/\r?\n/).join(" | ")}`);
  return output;
}

async function stepStatsExportAndBackup() {
  // Thống kê lưu lượng từ lịch sử của các bước trước.
  await nav("Truyền tệp", "Truyền tệp");
  await ui.click(find.text("button", "Thống kê"), "tab Thống kê");
  const chart = await ui.waitFor(`(() => {
    const svg = document.querySelector(".chart");
    const names = [...document.querySelectorAll(".traffic .table tbody tr")].map((tr) => tr.cells[0].textContent);
    if (!svg || names.length === 0) return null;
    const tall = (selector) => [...svg.querySelectorAll(selector)].filter((bar) => Number(bar.getAttribute("height")) > 0).length;
    return { label: svg.getAttribute("aria-label"), days: svg.querySelectorAll(".chart-day").length, up: tall(".bar-up"), down: tall(".bar-down"), names };
  })()`, "biểu đồ lưu lượng");
  check("Thống kê: biểu đồ 14 ngày có cột tải lên và tải xuống của hôm nay; bảng xếp các tài khoản đã truyền tệp",
    chart.days === 14 && chart.up >= 1 && chart.down >= 1 && chart.names.includes("ketoan") && chart.names.includes("kho") && chart.label.includes("tải lên"), js(chart));
  await shot("12a-traffic");

  // Xuất lịch sử ra CSV qua hộp thoại lưu tệp của Windows.
  await ui.click(find.text("button", "Lịch sử"), "tab Lịch sử");
  await ui.waitFor(`!!(${find.text("button", "Xuất CSV")})`, "nút Xuất CSV");
  const csvPath = path.join(WORK, "lịch sử.csv");
  const csvDialog = await withFileDialog(csvPath, () => ui.click(find.text("button", "Xuất CSV"), "nút Xuất CSV"));
  await waitToast("dòng lịch sử");
  const csv = readFileSync(csvPath, "utf8");
  const lines = csv.trim().split("\r\n");
  const history = (await ctl("history", "--limit", "500")).entries;
  check("Xuất CSV: tệp lưu qua hộp thoại của Windows là UTF-8 có BOM, mỗi lượt truyền trong lịch sử một dòng, giữ nguyên tên tệp tiếng Việt",
    csvDialog.includes("OK") && csv.charCodeAt(0) === 0xfeff && lines[0].includes("Tài khoản") && lines.length === history.length + 1 && csv.includes(VN_NAME),
    `${csvDialog.trim()} | ${lines.length - 1} dòng / ${history.length} lượt`);

  // Chọn tệp khóa công khai thay vì dán.
  const keygen = path.join(OPENSSH, "ssh-keygen.exe");
  const key = path.join(WORK, "id_tu_tep");
  await run(keygen, ["-q", "-t", "ed25519", "-N", "", "-C", "tu-tep@kiem-thu", "-f", key]);
  await nav("Tài khoản", "Tài khoản");
  await ui.click(find.aria("Khóa SSH của kho"), "nút Khóa SSH của kho");
  await waitDialog(true);
  const keyDialog = await withFileDialog(`${key}.pub`, () => ui.click(find.text("button", "Chọn tệp khóa…"), "nút Chọn tệp khóa"));
  const pasted = await ui.waitFor(`(() => { const value = (${find.label("Thêm khóa công khai")})?.value ?? ""; return value.includes("tu-tep@kiem-thu") ? value : null; })()`, "nội dung tệp khóa trong ô nhập");
  await ui.click(find.text("button", "Thêm khóa"), "nút Thêm khóa");
  await waitToast("Đã thêm khóa SSH cho kho");
  const keyLogin = await sftpWithKey("kho", key);
  check("Khóa SSH: chọn tệp .pub bằng hộp thoại mở tệp của Windows thì nội dung được điền vào ô nhập và khóa dùng để đăng nhập được",
    keyDialog.includes("OK") && pasted.startsWith("ssh-ed25519 ") && keyLogin.code === 0, `${keyDialog.trim()} | ${keyLogin.output}`);
  await ui.click(find.text("button", "Đóng"), "nút Đóng");
  await waitDialog(false);

  // Sao lưu cấu hình, đổi cấu hình, rồi khôi phục từ tệp.
  await nav("Cài đặt", "Cài đặt");
  const backupPath = path.join(WORK, "sao lưu.json");
  const saveDialog = await withFileDialog(backupPath, () => ui.click(find.text("button", "Sao lưu cấu hình…"), "nút Sao lưu cấu hình"));
  await waitToast("Đã sao lưu");
  const backupText = readFileSync(backupPath, "utf8");
  const backup = JSON.parse(backupText);
  const usernames = async () => (await ctl("snapshot")).snapshot.accounts.map((account) => account.username).sort();
  const before = await usernames();
  check("Sao lưu: tệp JSON chứa cài đặt và mọi tài khoản, mật khẩu chỉ ở dạng băm Argon2id",
    saveDialog.includes("OK") && backup.format === "fyleserver-backup" && js(backup.accounts.map((account) => account.username).sort()) === js(before)
      && backup.accounts.every((account) => account.password_hash.startsWith("$argon2id$")) && !backupText.includes(PASSWORDS.ketoan)
      && backup.settings.port === endpoint.port, `${saveDialog.trim()} | ${js(before)}`);

  await ctl("add-account", "tam-thoi", "--folder", SHARE.kho, "--access", "ro", "--password", "MatKhau-Tam-Thoi-1");
  await ctl("del-account", "kho");
  const changed = await usernames();
  const openDialog = await withFileDialog(backupPath, () => ui.click(find.text("button", "Khôi phục từ tệp…"), "nút Khôi phục từ tệp"));
  await waitDialog(true);
  const confirmText = await dialogText();
  await shot("12b-restore-confirm");
  await ui.click(find.text("button", "Khôi phục"), "nút Khôi phục");
  await waitToast("Đã khôi phục");
  await waitDialog(false);
  const after = await usernames();
  const login = await sftp("kho", ["pwd"]).done;
  const keyAgain = await sftpWithKey("kho", key);
  check("Khôi phục: chọn tệp sao lưu, hộp thoại nêu rõ sẽ thay những gì; xác nhận xong thì tài khoản trở lại đúng như lúc sao lưu, mật khẩu và khóa SSH cũ vẫn đăng nhập được",
    openDialog.includes("OK") && confirmText.includes(`${backup.accounts.length} tài khoản`) && confirmText.includes("sẽ bị thay")
      && js(changed) !== js(before) && js(after) === js(before) && login.code === 0 && keyAgain.code === 0,
    `${openDialog.trim()} | trước ${js(before)} | đổi ${js(changed)} | sau ${js(after)} | ${login.output} | ${keyAgain.output}`);
  await nav("Tài khoản", "Tài khoản");
  await waitRow("kho");
}

async function stepGuestAccount() {
  await nav("Tài khoản", "Tài khoản");
  await ui.click(find.text("button", "Tài khoản khách"), "nút Tài khoản khách");
  await waitDialog(true);
  await ui.type(find.label("Thư mục"), SHARE.kho, "ô Thư mục");
  await ui.click(find.text("button", "Tạo tài khoản khách"), "nút Tạo tài khoản khách");
  const username = await ui.waitFor(`document.querySelector("dialog[open] .guest-username")?.textContent`, "tên đăng nhập của tài khoản khách");
  const password = await ui.evaluate(`document.querySelector("dialog[open] .guest-password").textContent`);
  const link = await ui.evaluate(`document.querySelector("dialog[open] .qr")?.getAttribute("data-text")`);
  const modules = await ui.evaluate(`document.querySelector("dialog[open] .qr path")?.getAttribute("d").length ?? 0`);
  await shot("11c-guest-account");
  PASSWORDS[username] = password;
  const read = await sftp(username, ["ls"]).done;
  const write = await sftp(username, [`put "${VN_NAME}" "khách ghi.txt"`]).done;
  check("Tài khoản khách: tạo từ giao diện ra tên khach-xxxx và mật khẩu ngẫu nhiên, mã QR chứa đúng địa chỉ kèm thông tin đăng nhập; OpenSSH đăng nhập được bằng thông tin đó và chỉ được đọc",
    /^khach-[a-z0-9]{4}$/.test(username) && password.length === 12 && link === `sftp://${username}:${password}@${endpoint.host}:${endpoint.port}/` && modules > 500
      && read.code === 0 && !existsSync(path.join(SHARE.kho, "khách ghi.txt")), `${username} | ${link} | ${read.output} | ${write.output}`);
  await ui.click(find.text("button", "Xong"), "nút Xong");
  await waitDialog(false);
  const row = await waitRow(username);
  check("Tài khoản khách: hiện trong bảng với ghi chú Tài khoản khách và thời điểm hết hạn", row[1].includes("Tài khoản khách") && row[1].includes("Hết hạn"), js(row));
  await ui.click(find.aria(`Xóa tài khoản ${username}`), "nút xóa tài khoản khách");
  await waitDialog(true);
  await ui.click(find.text("button", "Xóa tài khoản"), "nút xác nhận xóa");
  await waitToast(`Đã xóa tài khoản ${username}`);
  await waitDialog(false);
}

async function stepImplicitFtpsAndCertificate() {
  if (!existsSync(CURL)) {
    check("FTPS ngầm định và chứng chỉ qua giao diện (cần curl.exe của Windows)", false, `không thấy ${CURL}`);
    return;
  }
  const certText = () => ui.evaluate(`document.querySelector(".cert")?.innerText ?? ""`);
  await nav("Cài đặt", "Cài đặt");
  const implicitPort = await freePort(endpoint.host);
  const box = `[...document.querySelectorAll("label.check")].find((el) => el.textContent.includes("Mở thêm cổng FTPS ngầm định"))?.querySelector("input")`;
  await ui.click(box, "ô Mở thêm cổng FTPS ngầm định");
  await ui.waitFor(`!!(${find.label("Cổng FTPS ngầm định")})`, "ô Cổng FTPS ngầm định");
  await ui.type(find.label("Cổng FTPS ngầm định"), String(implicitPort), "ô Cổng FTPS ngầm định");
  await saveSettings();
  await ui.waitFor(`document.body.innerText.includes(${js(`Đang lắng nghe tại cổng ${implicitPort}.`)})`, "cổng FTPS ngầm định đang lắng nghe");
  const listing = await curl("ketoan", ["-k", "-l", `ftps://${endpoint.host}:${implicitPort}/`]);
  const status = (await ctl("snapshot")).snapshot.status.ftp;
  const before = await certText();
  check("FTPS ngầm định: bật trong Cài đặt thì cổng riêng mở ngay; curl ftps:// (TLS từ đầu) đăng nhập và liệt kê được",
    status.implicit_port === implicitPort && listing.code === 0 && listing.output.length > 0, `${js(status.implicit_port)} | ${listing.output}`);
  check("Chứng chỉ FTPS: Cài đặt hiện chứng chỉ đang dùng là tự ký, kèm ngày hết hạn và đúng fingerprint mà service công bố",
    before.includes("Tự ký") && before.includes("FyleServer") && before.includes(status.certificate.fingerprint_sha256), before);

  const openssl = ["C:\\Program Files\\Git\\usr\\bin\\openssl.exe", "C:\\Program Files\\Git\\mingw64\\bin\\openssl.exe"].find((candidate) => existsSync(candidate));
  if (!openssl) {
    console.log("  bỏ qua bước nhập chứng chỉ do CA cấp: không có openssl");
  } else {
    // CA thử nghiệm cấp chứng chỉ cho đúng địa chỉ mà máy khách kết nối tới.
    writeFileSync(path.join(WORK, "openssl.cnf"), "[req]\ndistinguished_name = dn\n[dn]\n");
    writeFileSync(path.join(WORK, "san.ext"), `subjectAltName=DNS:ftp.kiem-thu.example,IP:${endpoint.host}\n`);
    const ssl = (...args) => run(openssl, args, { cwd: WORK, env: { ...process.env, OPENSSL_CONF: path.join(WORK, "openssl.cnf") }, windowsHide: true });
    const ec = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"];
    await ssl("req", "-x509", ...ec, "-keyout", "ca.key", "-out", "ca.crt", "-subj", "/CN=FyleServer Test CA", "-days", "30");
    await ssl("req", ...ec, "-keyout", "srv.key", "-out", "srv.csr", "-subj", "/CN=ftp.kiem-thu.example");
    await ssl("x509", "-req", "-in", "srv.csr", "-CA", "ca.crt", "-CAkey", "ca.key", "-CAcreateserial", "-out", "srv.crt", "-days", "30", "-extfile", "san.ext");
    const read = (name) => readFileSync(path.join(WORK, name), "utf8");

    await ui.click(find.text("button", "Nhập chứng chỉ…"), "nút Nhập chứng chỉ");
    await waitDialog(true);
    // Khóa của CA không phải khóa của chứng chỉ máy chủ: lỗi hiện ngay tại ô khóa riêng.
    await ui.type(find.label("Chứng chỉ"), read("srv.crt") + read("ca.crt"), "ô Chứng chỉ");
    await ui.type(find.label("Khóa riêng"), read("ca.key"), "ô Khóa riêng");
    await ui.click(find.text("button", "Nhập chứng chỉ"), "nút Nhập chứng chỉ");
    const mismatch = await ui.waitFor(`document.querySelector("dialog[open] .field-error")?.textContent`, "lỗi khóa riêng không khớp");
    await ui.type(find.label("Khóa riêng"), read("srv.key"), "ô Khóa riêng");
    await shot("12c-certificate-dialog");
    await ui.click(find.text("button", "Nhập chứng chỉ"), "nút Nhập chứng chỉ");
    await waitToast("Đã nhập chứng chỉ mới cho FTPS");
    await waitDialog(false);
    const imported = await ui.waitFor(`(() => { const text = document.querySelector(".cert")?.innerText ?? ""; return text.includes("FyleServer Test CA") ? text : null; })()`, "chứng chỉ mới trong Cài đặt");
    const trusted = ["--cacert", path.join(WORK, "ca.crt"), "--ssl-no-revoke"];
    const viaImplicit = await curl("ketoan", [...trusted, "-l", `ftps://${endpoint.host}:${implicitPort}/`]);
    const viaExplicit = await curl("ketoan", ["--ssl-reqd", ...trusted, "-l", ftpUrl("")]);
    const withoutCa = await curl("ketoan", ["--ssl-reqd", "--ssl-no-revoke", "-l", ftpUrl("")]);
    check("Chứng chỉ FTPS: khóa riêng không khớp bị báo lỗi tại ô nhập; nhập chứng chỉ do CA cấp thì Cài đặt hiện chủ thể và bên cấp mới, curl tin chuỗi chứng chỉ trên cả hai cổng mà không cần bỏ qua kiểm tra",
      mismatch.includes("không dùng được") && imported.includes("ftp.kiem-thu.example") && imported.includes("Do FyleServer Test CA cấp")
        && viaImplicit.code === 0 && viaExplicit.code === 0 && withoutCa.code !== 0, `${mismatch} | ${viaImplicit.output} | ${viaExplicit.output} | ${withoutCa.output}`);
    await ui.click(find.text("button", "Dùng lại chứng chỉ tự ký"), "nút Dùng lại chứng chỉ tự ký");
    await waitToast("Đã tạo chứng chỉ tự ký mới cho FTPS");
    const reset = await ui.waitFor(`(() => { const text = document.querySelector(".cert")?.innerText ?? ""; return text.includes("Tự ký") ? text : null; })()`, "chứng chỉ tự ký mới trong Cài đặt");
    check("Chứng chỉ FTPS: Dùng lại chứng chỉ tự ký tạo chứng chỉ mới với fingerprint khác", !reset.includes(status.certificate.fingerprint_sha256) && reset.includes("FyleServer"), reset);
  }

  // Tắt cổng ngầm định để các bước sau như cũ.
  await ui.click(box, "ô Mở thêm cổng FTPS ngầm định");
  await saveSettings();
  await ui.waitFor(`!(${find.label("Cổng FTPS ngầm định")})`, "ô Cổng FTPS ngầm định ẩn đi");
  check("FTPS ngầm định: tắt trong Cài đặt thì cổng đóng lại", (await ctl("snapshot")).snapshot.status.ftp.implicit_port === null);
}

async function stepDarkTheme() {
  const luminance = (color) => { const [r, g, b] = color.match(/[0-9.]+/g).map(Number); return (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255; };
  const colors = () => ui.evaluate(`(() => { const css = (selector, property) => { const el = document.querySelector(selector); return el ? getComputedStyle(el)[property] : ""; };
    return { theme: document.documentElement.dataset.theme, page: css("body", "backgroundColor"), text: css("body", "color"), card: css(".card", "backgroundColor"), input: css(".input", "backgroundColor") }; })()`);
  await nav("Cài đặt", "Cài đặt");
  const initial = await ui.evaluate(`(${find.label("Giao diện")}).value`);
  const light = await colors();
  await setSelect(find.label("Giao diện"), "dark");
  await ui.waitFor(`document.documentElement.dataset.theme === "dark"`, "giao diện tối");
  const dark = await colors();
  await shot("13a-dark-settings");
  await setSelect(find.label("Giao diện"), "system");
  const followsSystem = await ui.evaluate(`document.documentElement.dataset.theme === (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light")`);
  await setSelect(find.label("Giao diện"), "dark");
  await ui.waitFor(`document.documentElement.dataset.theme === "dark"`, "giao diện tối");
  await nav("Tổng quan", "Máy chủ");
  await shot("13b-dark-overview");
  await nav("Tài khoản", "Tài khoản");
  await ui.click(find.aria("Chỉnh quyền và thư mục của kho"), "nút chỉnh tài khoản kho");
  await waitDialog(true);
  await shot("13c-dark-account-dialog");
  await ui.click(find.text("button", "Hủy"), "nút Hủy");
  await waitDialog(false);
  await nav("Truyền tệp", "Truyền tệp");
  await ui.click(find.text("button", "Lịch sử"), "tab Lịch sử");
  await sleep(400);
  await shot("13d-dark-history");
  check("Giao diện tối: mặc định là Sáng; chọn Tối trong Cài đặt thì nền trang, thẻ và ô nhập chuyển sang màu tối, chữ chuyển sang màu sáng; chọn Theo Windows thì theo cài đặt của máy",
    initial === "light" && light.theme === "light" && followsSystem && luminance(light.page) > 0.8 && luminance(light.text) < 0.3 && dark.theme === "dark" && luminance(dark.page) < 0.15 && luminance(dark.card) < 0.25
      && luminance(dark.input) < 0.3 && luminance(dark.text) > 0.75, `${js(light)} | ${js(dark)}`);
  await nav("Cài đặt", "Cài đặt");
  await setSelect(find.label("Giao diện"), "light");
  await ui.waitFor(`document.documentElement.dataset.theme === "light"`, "giao diện sáng");
}

async function stepEnglish() {
  const navLabels = () => ui.evaluate(`[...document.querySelectorAll(".nav-item span")].map((el) => el.textContent)`);
  const switchLanguage = async (label, value, lang) => {
    await setSelect(find.label(label), value);
    // Đổi ngôn ngữ thì giao diện tải lại trang.
    await ui.waitFor(`document.documentElement.lang === ${js(lang)} && !!document.querySelector(".sidebar") && !!document.querySelector(".page-head h1")`, `giao diện ${lang}`, 30000);
  };
  // Tên tệp, thư mục và tài khoản do người dùng đặt vẫn có dấu: bỏ chúng ra rồi mới tìm chữ tiếng Việt còn sót.
  const snapshot = (await ctl("snapshot")).snapshot;
  const history = (await ctl("history", "--limit", "500")).entries;
  const data = new Set(["Tiếng Việt"]);
  for (const folder of snapshot.folders) for (const part of folder.path.split("\\")) data.add(part);
  for (const account of snapshot.accounts) for (const mount of account.mounts) data.add(mount.name);
  for (const entry of history) for (const part of [...entry.path.split("/"), ...(entry.renamed_to ?? "").split("/"), ...entry.real_path.split("\\")]) data.add(part);
  const known = [...data].filter((item) => /[\u00C0-\u1EF9]/.test(item)).sort((a, b) => b.length - a.length);
  const leftovers = async (where) => {
    const text = await ui.evaluate(`document.body.innerText + "\\n" + [...document.querySelectorAll("[aria-label], [title], [placeholder]")].map((el) => [el.getAttribute("aria-label"), el.getAttribute("title"), el.getAttribute("placeholder")].filter(Boolean).join("\\n")).join("\\n")`);
    const found = [];
    for (const raw of text.split("\n")) {
      let line = raw;
      for (const item of known) line = line.split(item).join("");
      if (/[\u00C0-\u1EF9]/.test(line)) found.push(`${where}: ${raw.trim().slice(0, 80)}`);
    }
    return [...new Set(found)];
  };

  await nav("Cài đặt", "Cài đặt");
  // Phép dò phải thấy chữ tiếng Việt khi giao diện còn là tiếng Việt, nếu không thì nó không chứng minh được gì.
  const detectsVietnamese = (await leftovers("vi")).length > 20;
  await switchLanguage("Ngôn ngữ", "en", "en");
  const labels = await navLabels();
  const untranslated = [];
  untranslated.push(...(await leftovers("Settings")));
  await shot("14a-english-settings");

  await nav("Overview", "Server");
  const overview = await ui.evaluate(`({ badge: document.querySelector(".connection .badge")?.textContent ?? "", cards: [...document.querySelectorAll(".folder-card:not(.folder-add)")].map((el) => el.innerText.replace(/\\s+/g, " ")) })`);
  untranslated.push(...(await leftovers("Overview")));
  await shot("14b-english-overview");

  await nav("Accounts", "Accounts");
  untranslated.push(...(await leftovers("Accounts")));
  await ui.click(find.aria("Edit access and folders of kho"), "nút chỉnh tài khoản kho");
  await waitDialog(true);
  for (const section of ["details.mounts", "details.limits:not(.mounts)"]) {
    if (!(await ui.evaluate(`document.querySelector("dialog[open] ${section}").open`))) await ui.click(`document.querySelector("dialog[open] ${section} > summary")`, `mục ${section}`);
  }
  // Ô ngày giờ viết theo ngôn ngữ của Windows; dòng bên dưới nhắc lại ngày bằng chữ để không nhầm ngày với tháng.
  await ui.evaluate(`(() => { const el = document.querySelector('dialog[open] input[type="datetime-local"]'); Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(el, "2031-12-08T14:30"); el.dispatchEvent(new Event("input", { bubbles: true })); })()`);
  const echo = await ui.waitFor(`document.querySelector("dialog[open] .expiry-echo")?.textContent`, "ngày hết hạn viết bằng chữ");
  const dialog = await dialogText();
  untranslated.push(...(await leftovers("Account dialog")));
  await shot("14c-english-account-dialog");
  await ui.click(find.text("button", "Cancel"), "nút Cancel");
  await waitDialog(false);

  await nav("Folders", "Folders");
  untranslated.push(...(await leftovers("Folders")));
  await nav("Transfers", "Transfers");
  for (const tab of ["History", "Sessions", "Statistics"]) {
    // Nhãn tab Phiên kèm số đếm nên tìm theo phần đầu của nhãn.
    await ui.click(`[...document.querySelectorAll('[role="tab"]')].find((el) => el.textContent.trim().startsWith(${js(tab)}))`, `tab ${tab}`);
    await sleep(500);
    untranslated.push(...(await leftovers(tab)));
  }
  const totals = await ui.evaluate(`document.querySelector(".traffic-totals")?.innerText.replace(/\\s+/g, " ") ?? ""`);
  await shot("14d-english-statistics");

  check("Tiếng Anh: chọn English trong Cài đặt thì thanh điều hướng, tiêu đề trang, nhãn trạng thái và hộp thoại chuyển sang tiếng Anh; số ít và số nhiều đúng (1 account), số viết kiểu Anh",
    js(labels) === js(["Overview", "Accounts", "Folders", "Transfers", "Settings"]) && overview.badge === "Running"
      && overview.cards.length > 0 && overview.cards.every((card) => /\b1 account\b|\b\d+ accounts\b/.test(card)) && !overview.cards.some((card) => /\b1 accounts\b/.test(card))
      && dialog.includes("Edit account kho") && dialog.includes("Folder") && dialog.includes("Read/Write") && dialog.includes("Storage quota")
      && echo === "Expires: 8 December 2031 at 14:30"
      && totals.includes("Upload") && /\d\.\d|\d (B|KB|MB|GB)/.test(totals) && !/\d,\d+ (KB|MB|GB)/.test(totals),
    `${js(labels)} | ${js(overview)} | ${totals} | ${echo}`);
  check("Tiếng Anh: không còn chữ tiếng Việt nào của giao diện trên Tổng quan, Tài khoản (kể cả hộp thoại chỉnh), Thư mục, Truyền tệp (mọi tab) và Cài đặt",
    detectsVietnamese && untranslated.length === 0, `dò được tiếng Việt: ${detectsVietnamese} | ${untranslated.slice(0, 12).join(" | ")}`);

  await nav("Settings", "Settings");
  await switchLanguage("Language", "vi", "vi");
  check("Tiếng Anh: chọn lại Tiếng Việt thì giao diện trở về tiếng Việt", js(await navLabels()) === js(["Tổng quan", "Tài khoản", "Thư mục", "Truyền tệp", "Cài đặt"]));
}

async function stepCloseToTray() {
  const option = `[...document.querySelectorAll("label.check")].find((el) => el.textContent.includes("Thu về khay hệ thống"))?.querySelector("input")`;
  await nav("Cài đặt", "Cài đặt");
  // Windows tự hiển thị thông báo nên kịch bản chỉ kiểm được là lệnh gửi thông báo chạy không lỗi.
  const sent = await ui.evaluate(`window.__TAURI_INTERNALS__.invoke("notify", { title: "FyleServer đã nhận tệp", body: "Kiểm thử thông báo & <ký tự đặc biệt>" }).then(() => "ok", (error) => String(error))`);
  check("thông báo của Windows: lệnh gửi thông báo chạy không lỗi", sent === "ok", sent);
  const initially = await ui.evaluate(`(${option}).checked`);
  await ui.click(option, "ô Thu về khay hệ thống khi đóng cửa sổ");
  await ui.waitFor(`(${option}).checked`, "tùy chọn thu về khay được bật");
  await sleep(500);
  // Đóng cửa sổ như người dùng bấm nút X: ứng dụng phải còn chạy, chỉ ẩn cửa sổ.
  const child = desktop;
  // Windows chỉ báo MainWindowHandle khác 0 khi tiến trình còn cửa sổ đang hiển thị.
  const visibleWindow = async () => Number((await run("powershell.exe", ["-NoProfile", "-Command", `(Get-Process -Id ${child.pid}).MainWindowHandle`], { encoding: "utf8", windowsHide: true })).stdout.trim());
  const before = await visibleWindow();
  await run("taskkill", ["/PID", String(child.pid)]).catch(() => undefined);
  await sleep(2500);
  // Cửa sổ chính (handle lấy trước khi đóng) phải còn tồn tại nhưng không còn hiển thị.
  const probe = `Add-Type -Namespace Fyle -Name Win -MemberDefinition '[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h); [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr h);'; "$([Fyle.Win]::IsWindow([IntPtr]${before})),$([Fyle.Win]::IsWindowVisible([IntPtr]${before}))"`;
  const after = (await run("powershell.exe", ["-NoProfile", "-Command", probe], { encoding: "utf8", windowsHide: true })).stdout.trim();
  check("tùy chọn Thu về khay hệ thống: đóng cửa sổ chỉ ẩn cửa sổ, ứng dụng vẫn chạy",
    !initially && child.exitCode === null && before !== 0 && after === "True,False", `exit=${child.exitCode} cửa sổ=${before} tồn tại,hiển thị=${after}`);
  // Kịch bản không bấm được vào khay hệ thống: tắt hẳn ứng dụng rồi mở lại để kiểm tra tùy chọn được nhớ.
  ui.close();
  ui = null;
  desktop = null;
  child.kill();
  await new Promise((resolve) => child.once("exit", resolve));
  await startDesktop();
  await nav("Cài đặt", "Cài đặt");
  const remembered = await ui.waitFor(`(${option}) ? { checked: (${option}).checked } : null`, "ô tùy chọn sau khi mở lại");
  await ui.click(option, "ô Thu về khay hệ thống khi đóng cửa sổ");
  await ui.waitFor(`!(${option}).checked`, "tùy chọn thu về khay được tắt");
  await sleep(500);
  check("tùy chọn Thu về khay hệ thống được nhớ qua lần mở lại ứng dụng và tắt lại được", remembered.checked === true);
}

async function stepPortConflicts() {
  const blocker = net.createServer();
  await new Promise((resolve) => blocker.listen(0, endpoint.host, resolve));
  const taken = blocker.address().port;
  const original = endpoint.port;
  await nav("Cài đặt", "Cài đặt");
  await ui.type(find.label("Cổng"), String(taken), "ô Cổng");
  const warning = await ui.waitFor(`document.querySelector(".notice-info")?.textContent`, "cảnh báo khởi động lại listener");
  check("Cài đặt: báo trước khi thay đổi cần khởi động lại listener", warning.includes("khởi động lại listener") && warning.includes(String(taken)), warning);
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  const error = await ui.waitFor(`document.querySelector(".notice-bad")?.textContent`, "lỗi cổng bị chiếm");
  const still = (await ctl("snapshot")).snapshot.status;
  check("cổng bị chiếm khi đang chạy: báo đúng tiến trình giữ cổng, cấu hình và listener cũ giữ nguyên",
    error.includes("Cổng đang được chương trình khác sử dụng") && error.includes(`PID ${process.pid}`) && still.listener.port === original && still.settings.port === original, error);
  await shot("11-port-in-use");
  await ui.click(find.text("button", "Hoàn tác"), "nút Hoàn tác");

  await nav("Tổng quan", "Máy chủ");
  await ui.click(find.text("button", "Dừng máy chủ"), "nút Dừng máy chủ");
  await waitBadge("Đang tắt");
  await nav("Cài đặt", "Cài đặt");
  await ui.type(find.label("Cổng"), String(taken), "ô Cổng");
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  await waitToast("Đã lưu thay đổi");
  await nav("Tổng quan", "Máy chủ");
  await ui.click(find.text("button", "Bật máy chủ"), "nút Bật máy chủ");
  await waitBadge("Không bật được");
  const failed = await ui.waitFor(`document.querySelector(".connection .notice-bad")?.textContent`, "lý do không bật được");
  check("bật máy chủ trên cổng bị chiếm: trạng thái Không bật được kèm tên tiến trình đang giữ cổng",
    failed.includes(`Cổng ${taken} đang được dùng bởi node.exe (PID ${process.pid})`), failed);
  await shot("12-listener-failed");
  await new Promise((resolve) => blocker.close(resolve));
  endpoint.port = taken;
  await startListenerFromUi();
  check("cổng được nhả: bật lại thành công", (await ui.evaluate(`document.querySelector(".address")?.textContent`)) === `sftp://${endpoint.host}:${taken}`);

  await nav("Cài đặt", "Cài đặt");
  await ui.type(find.label("Cổng"), String(original), "ô Cổng");
  await ui.click(find.text("button", "Lưu thay đổi"), "nút Lưu thay đổi");
  await waitToast("Máy chủ đang lắng nghe trên địa chỉ mới");
  endpoint.port = original;
  const moved = await sftp("ketoan", ["pwd"]).done;
  check("đổi cổng khi đang chạy: listener chuyển sang cổng mới và nhận kết nối", moved.code === 0, moved.output);
}

async function stepFolderProblems() {
  const locked = path.join(WORK, "Khóa quyền");
  const doomed = path.join(WORK, "Sẽ bị xóa");
  for (const dir of [locked, doomed]) mkdirSync(dir, { recursive: true });
  await run("icacls", [locked, "/deny", `${process.env.USERNAME}:(OI)(CI)(RD,WD,AD)`], { windowsHide: true });
  try {
    await nav("Thư mục", "Thư mục");
    await addFolderByTyping(path.join(WORK, "Không tồn tại"));
    await ui.waitFor(`document.querySelector("dialog[open] .field-error")?.textContent.includes("không tồn tại")`, "lỗi thư mục không tồn tại");
    check("thêm đường dẫn không tồn tại: báo lỗi ngay trong hộp thoại", true);
    await ui.click(find.text("button", "Hủy"), "nút Hủy");
    await waitDialog(false);
    for (const dir of [locked, doomed]) {
      await addFolderByTyping(dir);
      await waitDialog(false);
    }
    rmSync(doomed, { recursive: true });
    await ui.click(find.text("button", "Kiểm tra lại"), "nút Kiểm tra lại");
    await ui.waitFor(`[...document.querySelectorAll(".table tbody tr")].some((tr) => tr.innerText.includes("Không tồn tại"))`, "trạng thái Không tồn tại");
    const list = await pathRows();
    const lockedRow = list.find((row) => row.path === locked);
    check("thư mục thiếu quyền NTFS: báo đúng lỗi mà service quan sát được", !!lockedRow && lockedRow.text.includes("Thiếu quyền NTFS") && lockedRow.text.includes("Access is denied"), js(lockedRow));
    check("thư mục đã bị xóa khỏi đĩa: báo Không tồn tại sau khi kiểm tra lại", list.some((row) => row.path === doomed && row.text.includes("Không tồn tại")), js(list));
    await shot("13-folders-status");
    await ui.click(`[...document.querySelectorAll(".table tbody tr")].find((tr) => tr.querySelector(".path-full")?.title === ${js(locked)})?.querySelector(".link-inline")`, "liên kết Cách cấp quyền cho dịch vụ");
    await waitDialog(true);
    const grant = await dialogText();
    check("thư mục thiếu quyền NTFS: có hướng dẫn cấp quyền cho tài khoản dịch vụ kèm lệnh icacls sao chép được",
      grant.includes(`icacls "${locked}" /grant "`) && grant.includes(":(OI)(CI)M") && (await exists(find.aria("Sao chép lệnh cấp quyền"))), grant);
    await shot("13b-grant-dialog");
    await ui.click(find.text("button", "Đóng"), "nút Đóng");
    await waitDialog(false);
    await ui.click(`[...document.querySelectorAll(".table tbody tr")].find((tr) => tr.querySelector(".path-full")?.title === ${js(doomed)})?.querySelector('button[aria-label="Gỡ thư mục khỏi danh sách"]')`, "nút gỡ thư mục");
    await waitToast("Đã gỡ thư mục khỏi danh sách");
  } finally {
    await run("icacls", [locked, "/remove:d", process.env.USERNAME], { windowsHide: true }).catch(() => undefined);
  }
}

async function stepServiceRestart() {
  const before = (await ctl("snapshot")).snapshot;
  const historyBefore = (await ctl("history", "--limit", "500")).entries.length;
  service.kill();
  await ui.waitFor(`document.querySelector(".gate h1")?.textContent`, "màn hình báo service không chạy", 20000);
  check("service dừng: giao diện báo rõ tình trạng thay vì hiện dữ liệu cũ", (await ui.evaluate(`!document.querySelector(".table")`)));
  await shot("14-service-down");
  startService();
  await waitService();
  await ui.waitFor(`!!document.querySelector(".page-head h1")`, "giao diện tự kết nối lại", 30000);
  await nav("Tổng quan", "Máy chủ");
  await waitBadge("Đang chạy", 30000);
  const after = (await ctl("snapshot")).snapshot;
  const historyAfter = (await ctl("history", "--limit", "500")).entries.length;
  await ui.click(find.text("button", "Chi tiết kết nối và fingerprint"), "mở chi tiết kết nối");
  const shown = await ui.waitFor(`document.querySelector(".details code")?.textContent`, "fingerprint sau khi khởi động lại");
  check("khởi động lại service: fingerprint host key không đổi", shown === before.status.host_key.fingerprint_sha256 && after.status.host_key.fingerprint_sha256 === shown, shown);
  check("khởi động lại service: tài khoản, quyền, thư mục và cấu hình được giữ nguyên",
    js(after.accounts) === js(before.accounts) && js(after.status.settings) === js(before.status.settings)
      && js(after.folders.map((f) => f.path)) === js(before.folders.map((f) => f.path)));
  check("khởi động lại service: lịch sử truyền được giữ và listener tự bật lại như trước", historyAfter === historyBefore && historyBefore > 0 && after.status.listener.state === "running", `${historyBefore} -> ${historyAfter}`);
  const login = await sftp("ketoan", ["ls"]).done;
  check("sau khi khởi động lại, máy khách đăng nhập và thấy tệp đã tải lên", login.code === 0 && login.output.includes("đóng mở.bin"), login.output);
}

async function stepLayouts() {
  const slow = sftp("kho", ['get "lớn.bin" bo-cuc.bin'], { limit: 2400 });
  const pages = [["Tổng quan", "Máy chủ", "overview"], ["Tài khoản", "Tài khoản", "accounts"], ["Thư mục", "Thư mục", "folders"], ["Truyền tệp", "Truyền tệp", "transfers"], ["Cài đặt", "Cài đặt", "settings"]];
  for (const [width, height, scale] of [[1280, 800, 1.25], [1280, 800, 1.5], [1024, 640, 1.25], [1024, 640, 1.5]]) {
    await ui.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: scale, mobile: false });
    const problems = [];
    for (const [label, title, id] of pages) {
      await nav(label, title);
      if (id === "overview") await waitRow("lớn.bin");
      await sleep(250);
      const layout = await ui.evaluate(`(() => {
        const inside = (el) => { const r = el.getBoundingClientRect(); return r.width > 0 && r.left >= 0 && r.top >= 0 && r.right <= innerWidth + 0.5 && r.bottom <= innerHeight + 0.5; };
        return {
          overflowX: document.documentElement.scrollWidth > innerWidth || document.querySelector(".content").scrollWidth > document.querySelector(".content").clientWidth,
          nav: [...document.querySelectorAll(".nav-item")].every(inside),
          title: inside(document.querySelector(".page-head h1")),
          actions: [...document.querySelectorAll(".page-actions .btn")].every(inside),
          flexible: Math.min(9999, ...[...document.querySelectorAll(".table:not(.table-compact) thead th")].filter((th) => th.getBoundingClientRect().width > 1 && !th.className.split(" ").some((name) => name.startsWith("w-"))).map((th) => th.getBoundingClientRect().width)),
          unlabeled: [...document.querySelectorAll("button")].filter((b) => !b.textContent.trim() && !b.getAttribute("aria-label")).length,
          clipped: [...document.querySelectorAll(".table td")].filter((td) => [...td.querySelectorAll("button, .switch")].some((el) => el.getBoundingClientRect().right > td.getBoundingClientRect().right - 8)).length,
        };
      })()`);
      layout.pathTails = await pathTailsVisible();
      if (id === "overview") {
        // Thông báo nằm trên cùng (ví dụ chế độ chỉ đọc) không được bị cột phải của Tổng quan che.
        const banner = await ui.evaluate(`(() => {
          const notice = document.createElement("div");
          notice.className = "notice notice-warn";
          notice.innerHTML = '<span>Bạn đang xem ở chế độ chỉ đọc. Thay đổi cấu hình, tài khoản và quyền cần quyền quản trị trên máy này.</span><button class="btn" aria-label="Mở bằng quyền quản trị">Mở bằng quyền quản trị</button>';
          const content = document.querySelector(".content");
          content.insertBefore(notice, content.querySelector(".toast-anchor"));
          const button = notice.querySelector("button");
          const box = button.getBoundingClientRect();
          const result = {
            right: Math.round(notice.getBoundingClientRect().right),
            asideLeft: Math.round(document.querySelector(".aside").getBoundingClientRect().left),
            buttonOnTop: document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2) === button,
            // Thông báo nổi phải hiện bên dưới thông báo cố định, không đè lên nó.
            toastsBelow: document.querySelector(".toasts").getBoundingClientRect().top >= notice.getBoundingClientRect().bottom,
          };
          return result;
        })()`);
        await shot(`size-${width}x${height}@${scale}-overview-banner`);
        await ui.evaluate(`document.querySelector(".content > .notice-warn")?.remove()`);
        if (banner.right > banner.asideLeft || !banner.buttonOnTop || !banner.toastsBelow) problems.push(`overview: thông báo trên cùng bị cột phải che ${js(banner)}`);
      }
      if (layout.overflowX || !layout.nav || !layout.title || !layout.actions || layout.unlabeled || layout.clipped || !layout.pathTails || layout.flexible < 200) problems.push(`${id}: ${js(layout)}`);
      await shot(`size-${width}x${height}@${scale}-${id}`);
    }
    check(`bố cục ${width}×${height} ở tỉ lệ ${scale * 100}%: không tràn ngang, điều hướng và thao tác chính nằm trong cửa sổ, cột tên tệp/đường dẫn đủ rộng, nút icon đều có nhãn, thông báo trên cùng không bị che`, problems.length === 0, problems.join(" | "));
    if (height === 640 && scale === 1.5) {
      // Biểu mẫu Cài đặt phải cuộn ở cửa sổ nhỏ: nút lưu vẫn phải nằm trong tầm nhìn.
      await ui.type(find.label("Thời gian khóa (giây)"), "301", "ô Thời gian khóa");
      await ui.evaluate(`document.querySelector(".page").scrollTo(0, 99999)`);
      await sleep(200);
      const reachable = await ui.evaluate(`(() => { const el = ${find.text("button", "Lưu thay đổi")}; if (!el) return null; const r = el.getBoundingClientRect(); return { top: r.top, bottom: r.bottom, scrolled: document.querySelector(".page").scrollTop, height: innerHeight }; })()`);
      check("cửa sổ 1024×640: sau khi cuộn biểu mẫu Cài đặt xuống cuối, nút Lưu thay đổi vẫn nằm trong tầm nhìn",
        !!reachable && reachable.scrolled > 0 && reachable.top >= 0 && reachable.bottom <= reachable.height, js(reachable));
      await shot("size-1024x640@1.5-settings-scrolled");
      await ui.click(find.text("button", "Hoàn tác"), "nút Hoàn tác");
    }
  }
  await ui.send("Emulation.clearDeviceMetricsOverride");
  await nav("Tổng quan", "Máy chủ");
  await ui.key("Tab", "Tab", 9);
  const focus = await ui.evaluate(`(() => { const el = document.activeElement; const style = getComputedStyle(el); return { tag: el.tagName, outline: style.outlineStyle, width: style.outlineWidth }; })()`);
  check("điều hướng bằng bàn phím: phần tử nhận focus có viền focus rõ ràng", focus.tag === "BUTTON" && focus.outline !== "none" && focus.width !== "0px", js(focus));
  await killTree(slow.child);
}

// ----- Chạy -----
async function main() {
  for (const file of [SERVICE, DESKTOP]) if (!existsSync(file)) throw new Error(`thiếu ${file}; hãy build trước`);
  if (PROFILE === "debug" && !(await fetch("http://localhost:1420/").then((r) => r.ok).catch(() => false))) {
    throw new Error("bản debug cần `pnpm dev` đang chạy ở cổng 1420 (hoặc dùng --profile release)");
  }
  if (existsSync(WORK)) {
    await run("icacls", [WORK, "/reset", "/T", "/C", "/Q"], { windowsHide: true }).catch(() => undefined);
    rmSync(WORK, { recursive: true, force: true });
  }
  for (const dir of [DATA, CLIENT, SHARE.ketoan, SHARE.kho]) mkdirSync(dir, { recursive: true });
  writeFileSync(path.join(WORK, "askpass.cmd"), "@echo %FYLE_PW%\r\n", "ascii");

  startService();
  await waitService();
  await startDesktop();
  console.log(`profile=${PROFILE} url=${ui.url} dpr=${await ui.evaluate("devicePixelRatio")} viewport=${await ui.evaluate("innerWidth + 'x' + innerHeight")}`);
  console.log(await ui.evaluate("navigator.userAgent"));

  const steps = [stepFirstRun, stepWizard, stepPickFolder, stepAccounts, stepSettings, stepStartAndCopy, stepNetworkAccess, stepClientTransfers, stepLiveProgress,
    stepFtp, stepSessions, stepSshKeys, stepBlockedAddress, stepCloseAndReopen, stepStopModes, stepAccountActions, stepAccountLimits, stepExtraFolders, stepGuestAccount, stepStatsExportAndBackup, stepImplicitFtpsAndCertificate, stepDarkTheme, stepEnglish, stepCloseToTray, stepPortConflicts, stepFolderProblems, stepServiceRestart, stepLayouts];
  for (const step of steps) {
    try {
      await step();
    } catch (error) {
      check(`${step.name} (dừng giữa chừng)`, false, error.message);
      if (ui) await shot(`fail-${step.name}`).catch(() => undefined);
      break;
    }
  }
}

let exitCode = 0;
try {
  mkdirSync(OUT, { recursive: true });
  await main();
} catch (error) {
  console.error(`Lỗi: ${error.message}`);
  exitCode = 2;
} finally {
  if (desktop) await closeDesktop().catch(() => undefined);
  service?.kill();
}
const failed = results.filter((item) => !item.ok).length;
console.log(`\nKết quả giao diện: ${results.length - failed} đạt, ${failed} lỗi`);
writeFileSync(path.join(OUT, "results.json"), JSON.stringify({ profile: PROFILE, finishedAt: new Date().toISOString(), results }, null, 2));
process.exit(exitCode || (failed ? 1 : 0));
