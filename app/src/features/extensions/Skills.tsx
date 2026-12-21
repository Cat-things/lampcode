import { useEffect, useState } from "react";
import { commands, type SkillsView } from "../../ipc/bindings";
import { errorText } from "../../lib/format";

/** The user's own skills, and where to put more. */
export function Skills() {
  const [view, setView] = useState<SkillsView | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    const load = () =>
      commands.skillsList().then(
        (v) => alive && setView(v),
        (e) => alive && setError(errorText(e)),
      );
    void load();
    // Skills are files: look again when the user comes back from their editor.
    window.addEventListener("focus", load);
    return () => {
      alive = false;
      window.removeEventListener("focus", load);
    };
  }, []);

  return (
    <section aria-labelledby="skills-title" className="flex flex-col gap-3">
      <div>
        <h2 id="skills-title" className="text-base font-semibold">
          Skills
        </h2>
        <p className="text-ink-muted">
          Instructions for a kind of task. The agent sees each name and description, and reads the rest when a task fits.
        </p>
      </div>
      {error && (
        <p role="alert" className="text-danger">
          {error}
        </p>
      )}
      {view && view.skills.length > 0 && (
        <ul className="rounded-xl border border-line bg-surface-1 px-4">
          {view.skills.map((s) => (
            <li key={s.dir} className="border-t border-line py-2 first:border-t-0">
              <p className="font-medium">{s.name}</p>
              {s.description && <p className="line-clamp-2 text-ink-muted">{s.description}</p>}
            </li>
          ))}
        </ul>
      )}
      <p className="text-ink-muted">
        {view && view.skills.length === 0 && "No skills yet. "}
        To add one, make a folder with a <code>SKILL.md</code> file
        {view?.dir && (
          <>
            {" "}
            in <code className="break-all select-all">{view.dir}</code>
          </>
        )}
        , or in <code>.lampcode/skills</code> inside a project for that project only.
      </p>
    </section>
  );
}
