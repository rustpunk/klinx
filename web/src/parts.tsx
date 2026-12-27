import { useEffect, useId, useRef, useState } from "react";
import type { ReactNode } from "react";
import { count } from "./words";

export function Tabs<T extends string>({
  label,
  options,
  value,
  onChange,
  className = "tabs",
}: {
  label: string;
  options: readonly (readonly [T, string])[];
  value: T;
  onChange: (value: T) => void;
  className?: string;
}) {
  return (
    <div role="group" aria-label={label} className={className}>
      {options.map(([key, text]) => (
        <button key={key} aria-pressed={key === value} onClick={() => onChange(key)}>
          {text}
        </button>
      ))}
    </div>
  );
}

/** A panel behind a button, which gets the keyboard back when the panel closes. */
export function usePanel() {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  const was = useRef(false);
  useEffect(() => {
    if (was.current && !open) button.current?.focus();
    was.current = open;
  }, [open]);
  return { open, setOpen, button };
}

/** A small panel above its button. A click elsewhere or Escape closes it. */
export function Pop({ button, label, className = "", children }: { button: ReactNode; label: string; className?: string; children: (close: () => void) => ReactNode }) {
  const [open, setOpen] = useState(false);
  const menu = useRef<HTMLDivElement>(null);
  const way = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!open) return;
    const away = (e: Event) => {
      // What was pressed can be gone by now.
      if (!e.composedPath().includes(menu.current!)) setOpen(false);
    };
    addEventListener("pointerdown", away);
    addEventListener("focusin", away);
    return () => {
      removeEventListener("pointerdown", away);
      removeEventListener("focusin", away);
    };
  }, [open]);
  const close = () => {
    setOpen(false);
    way.current?.focus();
  };
  return (
    <div
      ref={menu}
      className="choose"
      onKeyDown={(e) => {
        if (e.key !== "Escape" || !open) return;
        // Escape would also close what this table is in.
        e.stopPropagation();
        close();
      }}
    >
      <button ref={way} aria-expanded={open} onClick={() => setOpen(!open)}>
        {button}
      </button>
      {open && (
        <div className={`pop ${className}`} role="group" aria-label={label}>
          {children(close)}
        </div>
      )}
    </div>
  );
}

/** A text box that applies its value when the person is done with it. */
export function Entry({
  label,
  value,
  onApply,
  code = false,
  lines = false,
  check,
  hidden = true,
  live = false,
  ...rest
}: {
  label: string;
  value: string;
  onApply: (value: string) => void;
  code?: boolean;
  lines?: boolean;
  /** Why a value cannot be applied. */
  check?: (value: string) => string | undefined;
  hidden?: boolean;
  /** Apply each keystroke, where nothing is tested or saved until later. */
  live?: boolean;
  placeholder?: string;
  className?: string;
}) {
  const id = useId();
  const [text, setText] = useState(value);
  useEffect(() => setText(value), [value]);
  const problem = text === value ? undefined : check?.(text);
  const apply = () => {
    if (text !== value && !problem) onApply(text);
  };
  const shared = {
    ...rest,
    id,
    value: text,
    "aria-label": hidden ? label : undefined,
    "aria-invalid": !!problem || undefined,
    "aria-describedby": problem ? `${id}-problem` : undefined,
    onBlur: apply,
    className: `${rest.className ?? ""} ${code ? "code" : ""}`.trim() || undefined,
    spellCheck: !code,
    autoComplete: "off",
  };
  return (
    <span className="entry">
      {!hidden && <label htmlFor={id}>{label}</label>}
      {lines ? (
        <textarea
          {...shared}
          rows={Math.min(8, text.split("\n").length + Math.floor(text.length / 70))}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape") setText(value);
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              apply();
            }
          }}
        />
      ) : (
        <input
          {...shared}
          onChange={(e) => {
            setText(e.target.value);
            if (live && !check?.(e.target.value)) onApply(e.target.value);
          }}
          onKeyDown={(e) => {
            if (e.key === "Escape") setText(value);
            if (e.key === "Enter") apply();
          }}
        />
      )}
      {problem && (
        <span id={`${id}-problem`} className="problem-text">
          {problem}
        </span>
      )}
    </span>
  );
}

export function Pick({
  label,
  value,
  options,
  onChange,
  code = false,
}: {
  label: string;
  /** Undefined if the file sets it in a way that cannot be read. */
  value: string | undefined;
  options: readonly (string | readonly [string, string])[];
  onChange: (value: string) => void;
  code?: boolean;
}) {
  const all = options.map((o) => (typeof o === "string" ? ([o, o] as const) : o));
  // Never show a different value from the one in the file.
  const known = all.some(([v]) => v === value);
  return (
    <select
      aria-label={label}
      value={value ?? ""}
      onChange={(e) => onChange(e.target.value)}
      className={code ? "code" : undefined}
    >
      {!known && <option value={value ?? ""}>{value === undefined ? "Set in the YAML" : value || "Choose"}</option>}
      {all.map(([v, text]) => (
        <option key={v} value={v}>
          {text}
        </option>
      ))}
    </select>
  );
}

export function Line({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="line">
      <span className="line-label">{label}</span>
      <div className="line-body">{children}</div>
    </div>
  );
}

/** Which part of a long list is shown, with a way to the rest. */
export function Pager({ at, size, total, onPage, children }: { at: number; size: number; total: number; onPage: (at: number) => void; children?: ReactNode }) {
  if (!total) return null;
  return (
    <div className="row">
      <span className="hint grow shown-part">
        {count(at * size + 1)} to {count(Math.min(total, (at + 1) * size))} of {count(total)}
      </span>
      {total > size && (
        <>
          <button disabled={!at} onClick={() => onPage(at - 1)}>
            Previous
          </button>
          <button disabled={(at + 1) * size >= total} onClick={() => onPage(at + 1)}>
            Next
          </button>
        </>
      )}
      {children}
    </div>
  );
}

/** The engine's own words, beside plain ones that say the same. */
export const Original = ({ says, message }: { says: string; message: string }) =>
  message === says ? null : (
    <details className="original">
      <summary>Message from Clinker</summary>
      <p className="code wrap">{message}</p>
    </details>
  );
