// Điều khiển WebView2 của ứng dụng FyleServer qua Chrome DevTools Protocol.
// Chuột và bàn phím được gửi qua miền Input của CDP nên đi đúng đường xử lý sự kiện
// của trình duyệt (kể cả kiểm tra phần tử có bị che hay không) mà không chiếm con
// trỏ chuột thật của người dùng.

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export async function connectCdp(port, timeoutMs = 30000) {
  const deadline = Date.now() + timeoutMs;
  let page = null;
  while (!page) {
    try {
      const targets = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
      page = targets.find((target) => target.type === "page" && !target.url.startsWith("devtools://"));
    } catch {
      // WebView2 chưa mở cổng gỡ lỗi.
    }
    if (!page) {
      if (Date.now() > deadline) throw new Error(`không nối được CDP ở cổng ${port}`);
      await sleep(250);
    }
  }
  const socket = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    socket.onopen = resolve;
    socket.onerror = () => reject(new Error("không mở được WebSocket CDP"));
  });
  let nextId = 1;
  const pending = new Map();
  socket.onmessage = (message) => {
    const data = JSON.parse(message.data);
    const waiter = data.id ? pending.get(data.id) : null;
    if (!waiter) return;
    pending.delete(data.id);
    if (data.error) waiter.reject(new Error(data.error.message));
    else waiter.resolve(data.result);
  };
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      socket.send(JSON.stringify({ id, method, params }));
    });

  const evaluate = async (expression) => {
    const result = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (result.exceptionDetails) {
      throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text);
    }
    return result.result.value;
  };

  const waitFor = async (expression, what, timeout = 15000) => {
    const end = Date.now() + timeout;
    for (;;) {
      const value = await evaluate(expression).catch(() => null);
      if (value) return value;
      if (Date.now() > end) throw new Error(`hết thời gian chờ: ${what}`);
      await sleep(100);
    }
  };

  /** Nhấp chuột thật vào giữa phần tử do biểu thức `finder` trả về. */
  const click = async (finder, what) => {
    const target = await evaluate(`(() => {
      const el = ${finder};
      if (!el) return null;
      el.scrollIntoView({ block: "center", inline: "center" });
      const r = el.getBoundingClientRect();
      const x = r.left + r.width / 2, y = r.top + r.height / 2;
      const hit = document.elementFromPoint(x, y);
      return { x, y, disabled: el.disabled === true, hit: !!hit && (hit === el || el.contains(hit) || hit.contains(el)) };
    })()`);
    if (!target) throw new Error(`không tìm thấy phần tử: ${what}`);
    if (target.disabled) throw new Error(`phần tử đang bị vô hiệu hóa: ${what}`);
    if (!target.hit) throw new Error(`phần tử bị che, người dùng không bấm được: ${what}`);
    const base = { x: target.x, y: target.y, button: "left", clickCount: 1 };
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: target.x, y: target.y });
    await send("Input.dispatchMouseEvent", { type: "mousePressed", ...base });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", ...base });
  };

  /** Nhấp vào ô nhập, chọn hết nội dung cũ rồi gõ văn bản mới. */
  const type = async (finder, text, what) => {
    await click(finder, what);
    await evaluate(`(() => { const el = ${finder}; el.focus(); el.select?.(); })()`);
    if (text === "") await send("Input.dispatchKeyEvent", { type: "keyDown", key: "Delete", code: "Delete", windowsVirtualKeyCode: 46 });
    else await send("Input.insertText", { text });
  };

  const key = async (name, code, virtualKey) => {
    const event = { key: name, code, windowsVirtualKeyCode: virtualKey, nativeVirtualKeyCode: virtualKey };
    await send("Input.dispatchKeyEvent", { type: "keyDown", ...event });
    await send("Input.dispatchKeyEvent", { type: "keyUp", ...event });
  };

  const screenshot = async () => Buffer.from((await send("Page.captureScreenshot", { format: "png" })).data, "base64");

  return { send, evaluate, waitFor, click, type, key, screenshot, url: page.url, close: () => socket.close() };
}

// Biểu thức tìm phần tử. Khi có hộp thoại đang mở, chỉ tìm bên trong hộp thoại.
const SCOPE = `(document.querySelector("dialog[open]") ?? document)`;
export const find = {
  text: (tag, text) => `[...${SCOPE}.querySelectorAll(${JSON.stringify(tag)})].find((el) => el.textContent.trim() === ${JSON.stringify(text)})`,
  label: (text) => `(() => { const label = [...${SCOPE}.querySelectorAll("label")].find((el) => el.textContent.trim() === ${JSON.stringify(text)}); return label ? document.getElementById(label.htmlFor) : null; })()`,
  aria: (label) => `${SCOPE}.querySelector(${JSON.stringify(`[aria-label="${label}"]`)})`,
  css: (selector) => `${SCOPE}.querySelector(${JSON.stringify(selector)})`,
  nav: (text) => `[...document.querySelectorAll(".nav-item")].find((el) => el.querySelector("span")?.textContent === ${JSON.stringify(text)})`,
};

export { sleep };
