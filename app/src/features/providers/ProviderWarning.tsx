/** Prominent notice from a provider preset (for example a terms-of-use restriction). Renders nothing without one. */
export function ProviderWarning({ text }: { text?: string | null }) {
  if (!text) return null;
  return (
    <div role="alert" className="mt-3 rounded-lg border border-danger/60 bg-danger/10 p-3 text-ink">
      <p className="font-medium">Read before adding a key</p>
      <p className="mt-1 select-text break-words text-ink-muted">{text}</p>
    </div>
  );
}
