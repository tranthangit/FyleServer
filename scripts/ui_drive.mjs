// Công cụ nhỏ để xem nhanh giao diện FyleServer đang chạy (WebView2) qua CDP.
//
//   set WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9223
//   target\debug\FyleServer.exe
//   node scripts/ui_drive.mjs shot <tệp.png> | eval <biểu thức JS> | size <rộng> <cao> [tỉ lệ] | reset-size

import { writeFileSync } from "node:fs";
import { connectCdp } from "./ui/cdp.mjs";

const [command, ...args] = process.argv.slice(2);
const ui = await connectCdp(process.env.FYLE_CDP_PORT ?? "9223", 5000);
try {
  if (command === "shot") {
    writeFileSync(args[0], await ui.screenshot());
    console.log(`đã lưu ${args[0]}`);
  } else if (command === "eval") {
    const value = await ui.evaluate(args.join(" "));
    console.log(typeof value === "string" ? value : JSON.stringify(value));
  } else if (command === "size") {
    await ui.send("Emulation.setDeviceMetricsOverride", { width: Number(args[0]), height: Number(args[1]), deviceScaleFactor: Number(args[2] ?? 1), mobile: false });
  } else if (command === "reset-size") {
    await ui.send("Emulation.clearDeviceMetricsOverride");
  } else {
    throw new Error("lệnh không hợp lệ");
  }
} finally {
  ui.close();
}
