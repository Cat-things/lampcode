import type { ReactNode } from "react";
import type { Theme } from "../../ipc/bindings";
import { CheckNow } from "../onboarding/UpdateNotice";
import { useSettings } from "../../settings/SettingsProvider";
import { openRecap, recapYearFor } from "../recap/recap";
import { About } from "./About";
import { DataControls } from "./DataControls";
import { KeychainTest } from "./KeychainTest";
import { NetworkList } from "./NetworkList";
import { OldChats } from "./OldChats";
import { SecurityRules } from "./SecurityRules";
import { Switch } from "./Switch";

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="border-t border-line py-6 first:border-t-0">
      <h2 className="mb-3 text-base font-semibold">{title}</h2>
      {children}
    </section>
  );
}

const THEMES: { value: Theme; label: string }[] = [
  { value: "dark", label: "Dark" },
  { value: "light", label: "Light" },
  { value: "system", label: "Match system" },
];

export function SettingsPage() {
  const { settings, update } = useSettings();
  const updatesOn = settings.updateCheck === "enabled";
  const recapOn = !settings.recapDisabled;
  const recapYear = recapYearFor(new Date());

  return (
    <div className="mx-auto max-w-2xl p-8">
      <h1 className="text-xl font-semibold tracking-tight">Settings</h1>

      <Section title="Appearance">
        <div role="radiogroup" aria-label="Theme" className="inline-flex rounded-lg border border-line p-1">
          {THEMES.map((t) => (
            <button
              key={t.value}
              type="button"
              role="radio"
              aria-checked={settings.theme === t.value}
              onClick={() => update({ theme: t.value })}
              className="h-8 rounded-md px-3 text-ink-muted aria-checked:bg-surface-3 aria-checked:text-ink"
            >
              {t.label}
            </button>
          ))}
        </div>
      </Section>

      <Section title="Notifications">
        <Switch
          id="attention-label"
          label="Flash the taskbar"
          hint="When a reply is done or needs your approval while you're in another window."
          on={!settings.attentionDisabled}
          onChange={(on) => void update({ attentionDisabled: !on })}
        />
      </Section>

      <Section title="Keys">
        <p className="mb-3 text-ink-muted">
          API keys are stored in your system keychain, or an encrypted file without one. Environment variables like <code>GROQ_API_KEY</code> override
          saved keys.
        </p>
        <KeychainTest />
      </Section>

      <Section title="Updates">
        <Switch
          id="updates-label"
          label="Check for updates on GitHub Releases"
          hint="Off means LampCode never contacts GitHub."
          on={updatesOn}
          onChange={(on) => void update({ updateCheck: on ? "enabled" : "disabled" })}
        />
        {updatesOn && <CheckNow />}
      </Section>
      <Section title="Year in review">
        <Switch
          id="recap-label"
          label="Show my yearly recap"
          hint="Opens once from December 20, built only from this computer's history. Nothing is sent anywhere."
          on={recapOn}
          onChange={(on) => void update({ recapDisabled: !on })}
        />
        {recapOn && recapYear !== null && (
          <button
            type="button"
            onClick={openRecap}
            className="mt-3 h-9 rounded-md border border-line-strong px-4 hover:bg-surface-2"
          >
            Open your {recapYear} recap
          </button>
        )}
      </Section>
      <Section title="Privacy">
        <p className="mb-3 text-ink-muted">
          No account, no telemetry. LampCode only talks to the hosts below, derived from the providers you set up.
        </p>
        <NetworkList />
      </Section>

      <Section title="Agent safety">
        <SecurityRules />
      </Section>

      <Section title="Your data">
        <p className="mb-3 text-ink-muted">Sessions live in a local database on this computer. They are yours to export or delete.</p>
        <OldChats />
        <DataControls />
      </Section>

      <Section title="About">
        <About />
      </Section>
    </div>
  );
}
