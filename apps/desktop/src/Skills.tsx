import { useCallback, useEffect, useState } from 'react'
import * as api from './api.ts'
import Panel from './Panel.tsx'

const TEMPLATE = `---
name: my-skill
description: One line saying when to use this skill
---
Steps the model should follow.
`

/** List, edit, turn on and off the owner's skills. */
export default function Skills(props: { onClose: () => void; onChange: () => void }) {
  const [skills, setSkills] = useState<api.Skill[] | null>(null)
  // `name` is the skill being edited (null for a new one); `text` its SKILL.md.
  const [editing, setEditing] = useState<{ name: string | null; text: string } | null>(null)
  const [error, setError] = useState<string | null>(null)

  const load = useCallback(() => {
    api.listSkills().then(setSkills, (e) => setError(String(e)))
  }, [])
  useEffect(load, [load])

  async function act(f: () => Promise<unknown>) {
    setError(null)
    try {
      await f()
      load()
      props.onChange()
      return true
    } catch (e) {
      setError(String(e))
      return false
    }
  }

  return (
    <Panel title="Quiver" wide onClose={props.onClose}>
      <div className="panel-body">
        <p className="muted small-text">
          Your quiver holds the skills Archer can draw on. A skill is a folder in Archer's data folder with a SKILL.md: a name and description in frontmatter, then instructions. The
          model sees each enabled skill's name and description and loads the rest when it needs it. It can also propose new skills,
          which you approve first.
        </p>

        <section className="mem-group">
          {skills?.length === 0 && <p className="muted small-text">Your quiver is empty. Add a skill below.</p>}
          {skills?.map((s) => (
            <SkillRow key={s.name} skill={s} act={act} onEdit={() => setEditing({ name: s.name, text: s.text })} />
          ))}
        </section>

        {editing ? (
          <section className="mem-group">
            <h3>{editing.name ? `Edit ${editing.name}` : 'New skill'}</h3>
            <textarea
              className="code-input"
              rows={14}
              spellCheck={false}
              value={editing.text}
              onChange={(e) => setEditing({ ...editing, text: e.target.value })}
              aria-label="SKILL.md"
            />
            <div className="row">
              <button
                className="btn primary"
                onClick={() => void act(() => api.saveSkill(editing.text, editing.name)).then((ok) => ok && setEditing(null))}
              >
                Save
              </button>
              <button className="btn ghost" onClick={() => setEditing(null)}>
                Cancel
              </button>
            </div>
          </section>
        ) : (
          <div>
            <button className="btn" onClick={() => setEditing({ name: null, text: TEMPLATE })}>
              New skill
            </button>
          </div>
        )}
        {error && <p className="status error flush">{error}</p>}
      </div>
    </Panel>
  )
}

function SkillRow(props: { skill: api.Skill; act: (f: () => Promise<unknown>) => Promise<boolean>; onEdit: () => void }) {
  const { skill: s, act } = props
  const [confirming, setConfirming] = useState(false)
  useEffect(() => {
    if (!confirming) return
    const t = setTimeout(() => setConfirming(false), 3000)
    return () => clearTimeout(t)
  }, [confirming])
  return (
    <div className={`mem-row ${s.enabled ? '' : 'pending'}`}>
      <input
        type="checkbox"
        checked={s.enabled}
        onChange={(e) => void act(() => api.setSkillEnabled(s.name, e.target.checked))}
        aria-label={`Enable ${s.name}`}
      />
      <span className="mem-text">
        <strong className="mono">{s.name}</strong> <span className="muted">{s.description}</span>
        {s.files.length > 0 && <span className="muted small-text"> · {s.files.length} file{s.files.length === 1 ? '' : 's'}</span>}
      </span>
      <button className="btn ghost small-btn" onClick={props.onEdit}>
        Edit
      </button>
      <button
        className={`btn small-btn ${confirming ? 'danger' : 'ghost'}`}
        onClick={() => (confirming ? void act(() => api.deleteSkill(s.name)) : setConfirming(true))}
      >
        {confirming ? 'Confirm delete' : 'Delete'}
      </button>
    </div>
  )
}
