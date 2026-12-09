// Thành phần giao diện dùng chung.

import { Check, CircleAlert, Copy, Info, X } from "lucide-react";
import { type ButtonHTMLAttributes, type ReactNode, useEffect, useId, useRef, useState } from "react";
import { toast, useAppState } from "../lib/store";
import { t } from "../lib/i18n";

type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: "primary" | "default" | "danger" | "ghost";
  icon?: ReactNode;
  busy?: boolean;
};

export function Button({ variant = "default", icon, busy, children, disabled, ...rest }: ButtonProps) {
  return (
    <button type="button" className={`btn btn-${variant}`} disabled={disabled || busy} aria-busy={busy} {...rest}>
      {icon}
      {children && <span>{children}</span>}
    </button>
  );
}

/** Nút chỉ có icon, bắt buộc có nhãn cho trình đọc màn hình và chú thích khi rê chuột. */
export function IconButton({ label, children, ...rest }: ButtonHTMLAttributes<HTMLButtonElement> & { label: string }) {
  return (
    <button type="button" className="icon-btn" aria-label={label} title={label} {...rest}>
      {children}
    </button>
  );
}

export async function copyText(text: string, what: string) {
  let copied = false;
  try {
    await navigator.clipboard.writeText(text);
    copied = true;
  } catch {
    // Clipboard API từ chối khi cửa sổ không có tiêu điểm: thử lại bằng lệnh copy.
    const area = document.createElement("textarea");
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.cssText = "position:fixed;top:0;left:0;opacity:0";
    (document.querySelector("dialog[open]") ?? document.body).appendChild(area);
    area.select();
    try {
      copied = document.execCommand("copy");
    } catch {
      copied = false;
    }
    area.remove();
  }
  toast(copied ? "success" : "error", copied ? t("Đã sao chép {0}", what) : t("Không sao chép được vào bộ nhớ tạm"));
  return copied;
}

export function CopyButton({ text, what }: { text: string; what: string }) {
  const [done, setDone] = useState(false);
  return (
    <IconButton
      label={done ? t("Đã sao chép {0}", what) : t("Sao chép {0}", what)}
      onClick={async () => {
        if (await copyText(text, what)) {
          setDone(true);
          window.setTimeout(() => setDone(false), 1600);
        }
      }}
    >
      {done ? <Check size={16} /> : <Copy size={16} />}
    </IconButton>
  );
}

export function Badge({ tone, children }: { tone: "ok" | "warn" | "bad" | "muted" | "info"; children: ReactNode }) {
  return (
    <span className={`badge badge-${tone}`}>
      <span className="badge-dot" aria-hidden="true" />
      {children}
    </span>
  );
}

/** Thanh tiến độ mảnh. Không biết tổng kích thước thì hiện dạng chạy liên tục. */
export function Progress({ percent, label }: { percent: number | null; label: string }) {
  return (
    <div
      className={`progress${percent === null ? " progress-unknown" : ""}`}
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={percent === null ? undefined : Math.round(percent)}
    >
      <div className="progress-bar" style={percent === null ? undefined : { width: `${percent}%` }} />
    </div>
  );
}

/**
 * Đường dẫn Windows: khi thiếu chỗ thì rút gọn phần giữa, luôn giữ ổ đĩa và thư mục
 * cuối. Xem đầy đủ khi rê chuột và sao chép được cả đường dẫn.
 */
export function PathText({ path }: { path: string }) {
  const parts = path.split("\\");
  const keep = parts.length >= 4 ? 2 : 1;
  const tail = parts.length > 1 ? "\\" + parts.slice(-keep).join("\\") : "";
  const head = parts.length > 1 ? parts.slice(0, -keep).join("\\") : path;
  return (
    <span className="path-text">
      <span className="mono path-full" title={path} aria-label={path}>
        <span className="path-head">{head}</span>
        {tail && <span className="path-tail">{tail}</span>}
      </span>
      <CopyButton text={path} what={t("đường dẫn")} />
    </span>
  );
}

export function Dialog({
  title,
  onClose,
  children,
  footer,
  width = 460,
}: {
  title: string;
  onClose: () => void;
  children: ReactNode;
  footer: ReactNode;
  width?: number;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  useEffect(() => {
    const dialog = ref.current;
    if (dialog && !dialog.open) dialog.showModal();
  }, []);
  return (
    <dialog
      ref={ref}
      className="dialog"
      style={{ width }}
      aria-labelledby={titleId}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
    >
      <header className="dialog-head">
        <h2 id={titleId}>{title}</h2>
        <IconButton label={t("Đóng")} onClick={onClose}>
          <X size={16} />
        </IconButton>
      </header>
      <div className="dialog-body">{children}</div>
      <footer className="dialog-foot">{footer}</footer>
    </dialog>
  );
}

export function Field({ label, hint, error, children }: { label: string; hint?: ReactNode; error?: string | null; children: (id: string) => ReactNode }) {
  const id = useId();
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      {children(id)}
      {error ? (
        <p className="field-error" role="alert">
          {error}
        </p>
      ) : (
        hint && <p className="field-hint">{hint}</p>
      )}
    </div>
  );
}

export function Notice({ tone, children, action }: { tone: "info" | "warn" | "bad"; children: ReactNode; action?: ReactNode }) {
  return (
    <div className={`notice notice-${tone}`} role={tone === "bad" ? "alert" : "status"}>
      <div className="notice-text">{children}</div>
      {action}
    </div>
  );
}

export function Empty({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <div className="empty">
      <p className="empty-title">{title}</p>
      {children && <p className="empty-text">{children}</p>}
    </div>
  );
}

export function Toasts() {
  const toasts = useAppState((state) => state.toasts);
  return (
    <div className="toasts" aria-live="polite">
      {toasts.map((item) => (
        <div key={item.id} className={`toast toast-${item.kind}${item.leaving ? " toast-leaving" : ""}`}>
          <span className="toast-icon" aria-hidden="true">
            {item.kind === "success" ? <Check size={16} strokeWidth={2.6} /> : item.kind === "error" ? <CircleAlert size={16} /> : <Info size={16} />}
          </span>
          <span className="toast-text">{item.text}</span>
          <span className="toast-timer" style={{ animationDuration: `${item.duration}ms` }} />
        </div>
      ))}
    </div>
  );
}
