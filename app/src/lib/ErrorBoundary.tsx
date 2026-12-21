import { Component, type ReactNode } from "react";
import { errorText } from "./format";

/** Keeps an error in one part of the window from blanking all of it. */
export class ErrorBoundary extends Component<{ what: string; children: ReactNode }, { error: string | null }> {
  state = { error: null };

  static getDerivedStateFromError(e: unknown) {
    return { error: errorText(e) };
  }

  render() {
    if (this.state.error === null) return this.props.children;
    return (
      <div role="alert" className="flex h-full flex-col items-start gap-2 overflow-auto bg-surface-1 p-5">
        <p className="font-medium">{this.props.what} stopped working.</p>
        <p className="font-mono text-[13px] break-all text-ink-muted select-text">{this.state.error}</p>
        <button type="button" onClick={() => this.setState({ error: null })} className="h-8 rounded-md border border-line-strong px-3">
          Try again
        </button>
      </div>
    );
  }
}
