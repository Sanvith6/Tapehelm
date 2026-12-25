import { IconAlert, IconCheck, IconShieldAlert, IconX } from './Icons';

export type ToastKind = 'success' | 'warn' | 'error' | 'info';

export interface ToastItem {
  id: number;
  kind: ToastKind;
  title: string;
  detail?: string;
}

export function ToastViewport({
  toasts,
  onDismiss,
}: {
  toasts: ToastItem[];
  onDismiss: (id: number) => void;
}) {
  return (
    <div
      className="th-toast-stack"
      role="region"
      aria-live="polite"
      aria-label="Execution notifications"
    >
      {toasts.map((t) => {
        const accent =
          t.kind === 'success'
            ? 'var(--bid-fg)'
            : t.kind === 'error'
              ? 'var(--ask-fg)'
              : t.kind === 'warn'
                ? 'var(--warn-fg)'
                : 'var(--vwap-fg)';
        return (
          <div
            key={t.id}
            className="th-toast"
            role={t.kind === 'error' ? 'alert' : 'status'}
            style={{ borderLeft: `3px solid ${accent}` }}
          >
            <div className="flex items-start gap-2.5 min-w-0">
              <span style={{ color: accent, marginTop: 1 }}>
                {t.kind === 'success' ? (
                  <IconCheck size={15} />
                ) : t.kind === 'error' ? (
                  <IconShieldAlert size={15} />
                ) : (
                  <IconAlert size={15} />
                )}
              </span>
              <div className="min-w-0">
                <div
                  className="text-[12.5px] font-semibold leading-tight"
                  style={{ color: 'var(--text-primary)' }}
                >
                  {t.title}
                </div>
                {t.detail && (
                  <div
                    className="text-[12px] font-mono-num mt-0.5 break-words"
                    style={{ color: 'var(--text-secondary)' }}
                  >
                    {t.detail}
                  </div>
                )}
              </div>
            </div>
            <button
              type="button"
              onClick={() => onDismiss(t.id)}
              aria-label="Dismiss notification"
              className="p-0.5 bg-transparent border-0 cursor-pointer shrink-0"
              style={{ color: 'var(--text-muted)' }}
            >
              <IconX size={13} />
            </button>
          </div>
        );
      })}
    </div>
  );
}
