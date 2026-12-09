#!/usr/bin/env node
// Kiểm tra từ điển tiếng Anh của giao diện (desktop/src/lib/en.ts):
//   - mọi chuỗi đi qua t("…") hoặc tc("ngữ cảnh", "…") trong desktop/src phải có bản dịch;
//   - bản dịch phải dùng đúng các chỗ trống {0}, {1}… của chuỗi gốc, và dạng số ít/số nhiều
//     {n|một|nhiều} chỉ được trỏ tới chỗ trống có thật;
//   - không còn mục nào thừa.
//
//   node scripts/i18n_check.mjs            báo chuỗi thiếu, thừa hoặc lệch chỗ trống
//   node scripts/i18n_check.mjs --missing  in các chuỗi chưa dịch dạng JSON
import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const SRC = path.join(path.dirname(fileURLToPath(import.meta.url)), "..", "desktop", "src");
const files = [];
(function walk(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full);
    else if (/\.tsx?$/.test(entry.name) && entry.name !== "en.ts") files.push(full);
  }
})(SRC);

// Chuỗi luôn nằm trong dấu nháy kép và viết theo kiểu JSON.
const STRING = String.raw`"(?:[^"\\]|\\.)*"`;
const CALL = new RegExp(String.raw`(?<![\w.])t\((${STRING})`, "g");
const CALL_WITH_CONTEXT = new RegExp(String.raw`(?<![\w.])tc\((${STRING}),\s*(${STRING})`, "g");
const used = new Set();
for (const file of files) {
  const text = readFileSync(file, "utf8");
  for (const match of text.matchAll(CALL)) used.add(JSON.parse(match[1]));
  // Từ điển tra theo `chuỗi|ngữ cảnh`.
  for (const match of text.matchAll(CALL_WITH_CONTEXT)) used.add(`${JSON.parse(match[2])}|${JSON.parse(match[1])}`);
}

const ENTRY = new RegExp(String.raw`^\s*(${STRING}):\s*(${STRING}),?\s*$`, "gm");
const dictionary = new Map();
for (const match of readFileSync(path.join(SRC, "lib", "en.ts"), "utf8").matchAll(ENTRY)) {
  dictionary.set(JSON.parse(match[1]), JSON.parse(match[2]));
}

const holes = (text) => [...new Set([...text.matchAll(/\{(\d+)\}/g)].map((match) => match[1]))].sort().join(",");
const plurals = (text) => [...text.matchAll(/\{(\d+)\|[^|{}]*\|[^{}]*\}/g)].map((match) => match[1]);
const missing = [...used].filter((key) => !dictionary.has(key));
const unused = [...dictionary.keys()].filter((key) => !used.has(key));
const mismatched = [...used].filter((key) => {
  if (!dictionary.has(key)) return false;
  const translation = dictionary.get(key);
  const expected = holes(key);
  return expected !== holes(translation) || plurals(translation).some((index) => !expected.split(",").includes(index));
});

if (process.argv.includes("--missing")) {
  console.log(JSON.stringify(missing, null, 1));
  process.exit(0);
}
console.log(`${used.size} chuỗi trong mã nguồn, ${dictionary.size} mục trong từ điển tiếng Anh`);
for (const [label, list] of [["Chưa có bản dịch", missing], ["Lệch chỗ trống {n}", mismatched], ["Không còn dùng", unused]]) {
  if (list.length > 0) console.log(`\n${label} (${list.length}):\n${list.map((key) => `  ${JSON.stringify(key)}`).join("\n")}`);
}
process.exit(missing.length + mismatched.length + unused.length > 0 ? 1 : 0);
