// Bộ icon điều hướng riêng của FyleServer: nét vát góc theo logo, hai tông (nét + mảng mờ),
// từng phần có lớp riêng để chuyển động khi rê chuột hoặc khi mục được chọn (xem app.css).

export type NavIconName = "overview" | "accounts" | "folders" | "transfers" | "settings";

const PARTS: Record<NavIconName, React.ReactNode> = {
  // Ba ô vát góc xếp lệch thay cho lưới bốn ô quen thuộc.
  overview: (
    <>
      <path className="ni-a ni-fill" d="M6.5 3H10v18H3V6.5z" />
      <path className="ni-b" d="M14 3h7v6h-7z" />
      <path className="ni-c ni-fill" d="M14 13h7v4.5L17.5 21H14z" />
    </>
  ),
  // Đầu lục giác và vai hình thang nghiêng.
  accounts: (
    <>
      <path className="ni-head ni-fill" d="M12 2.8l3.2 2.4v3.6L12 11.2 8.8 8.8V5.2z" />
      <path className="ni-body" d="M4.5 21l2.3-6.2h10.4L19.5 21z" />
    </>
  ),
  // Thư mục có tai vát và nắp trước nghiêng mở ra.
  folders: (
    <>
      <path d="M3 19V6.5L5.5 4H10l2 3h8.5v3" />
      <path className="ni-flap ni-fill" d="M3 19l3-9h16l-3 9z" />
    </>
  ),
  // Hai mũi tên ngược chiều, đuôi dài.
  transfers: (
    <>
      <path className="ni-up" d="M3 8.5h15l-4-4.5" />
      <path className="ni-down" d="M21 15.5H6l4 4.5" />
    </>
  ),
  // Hai thanh trượt với núm bát giác thay cho bánh răng.
  settings: (
    <>
      <path d="M3 7h7M18 7h3M3 17h3M14 17h7" />
      <path className="ni-knob1 ni-fill" d="M12.6 4.4h2.8L17 6v2l-1.6 1.6h-2.8L11 8V6z" />
      <path className="ni-knob2 ni-fill" d="M8.6 14.4h2.8L13 16v2l-1.6 1.6H8.6L7 18v-2z" />
    </>
  ),
};

export function NavIcon({ name }: { name: NavIconName }) {
  return (
    <svg className={`nav-icon ni-${name}`} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      {PARTS[name]}
    </svg>
  );
}
