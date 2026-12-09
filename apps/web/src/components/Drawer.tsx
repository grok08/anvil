import { useEffect, useRef, type ReactNode } from "react";
import { X } from "lucide-react";
import { useMediaQuery } from "../hooks/useMediaQuery.ts";

export interface DrawerProps {
  open: boolean;
  onClose: () => void;
  /** Which edge the drawer slides in from on compact viewports. */
  side: "left" | "right";
  /** CSS media query at which the panel becomes an inline column. */
  inlineQuery: string;
  /** Width of the panel in both modes, e.g. `w-72`. */
  widthClass: string;
  label: string;
  /** Hide the built-in compact close affordance when the panel has its own. */
  hideCompactClose?: boolean;
  children: ReactNode;
}

const FOCUSABLE =
  'a[href], button:not([disabled]), textarea:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])';

/**
 * A responsive panel: an inline column on wide screens and a modal drawer with
 * a scrim, Escape handling, focus containment and focus return on compact
 * screens.
 */
export function Drawer({
  open,
  onClose,
  side,
  inlineQuery,
  widthClass,
  label,
  hideCompactClose = false,
  children,
}: DrawerProps) {
  const isInline = useMediaQuery(inlineQuery);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const previousFocusRef = useRef<HTMLElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const compact = open && !isInline;

  useEffect(() => {
    if (!compact) {
      return;
    }
    const panel = panelRef.current;
    if (!panel) {
      return;
    }
    previousFocusRef.current =
      document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;

    const focusables = () =>
      Array.from(panel.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
        (element) => element.offsetParent !== null,
      );

    const first = focusables()[0];
    first?.focus({ preventScroll: true });

    const onKeyDown = (event: KeyboardEvent) => {
      // An open native dialog sits above the drawer, including after a resize.
      if (document.querySelector("dialog:modal")) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        onCloseRef.current();
        return;
      }
      if (event.key !== "Tab") {
        return;
      }
      const items = focusables();
      if (items.length === 0) {
        event.preventDefault();
        return;
      }
      const firstItem = items[0]!;
      const lastItem = items[items.length - 1]!;
      if (event.shiftKey && document.activeElement === firstItem) {
        event.preventDefault();
        lastItem.focus();
      } else if (!event.shiftKey && document.activeElement === lastItem) {
        event.preventDefault();
        firstItem.focus();
      }
    };

    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("keydown", onKeyDown, true);
      previousFocusRef.current?.focus({ preventScroll: true });
    };
  }, [compact]);

  if (!open) {
    return null;
  }

  if (isInline) {
    return (
      <div
        role="complementary"
        aria-label={label}
        className={`anvil-glass anvil-glass-chrome relative z-10 my-3 flex shrink-0 rounded-[1.35rem] ${side === "left" ? "ml-3" : "mr-3"} ${widthClass}`}
      >
        {children}
      </div>
    );
  }

  return (
    <>
      <div
        className="anvil-overlay fixed inset-0 z-40 bg-slate-950/45"
        aria-hidden="true"
        onClick={onClose}
      />
      <div
        ref={panelRef}
        role="dialog"
        aria-modal="true"
        aria-label={label}
        className={`anvil-glass anvil-glass-popover ${
          side === "left" ? "anvil-drawer-left left-2" : "anvil-drawer-right right-2"
        } fixed inset-y-2 z-50 flex max-w-[calc(100vw-1rem)] flex-col rounded-[1.35rem] ${widthClass}`}
      >
        {!hideCompactClose && (
          <button
            type="button"
            onClick={onClose}
            aria-label={`Close ${label}`}
            className="absolute right-2.5 top-2.5 z-10 inline-flex h-8 w-8 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          >
            <X className="h-4 w-4" />
          </button>
        )}
        {children}
      </div>
    </>
  );
}
