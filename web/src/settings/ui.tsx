/** A titled block of settings. */
export function Card({ icon, title, children, actions }: { icon: React.ReactNode; title: string; children: React.ReactNode; actions?: React.ReactNode }) {
  return (
    <section className="set-card">
      <header>
        {icon}
        <h2>{title}</h2>
        <div className="spacer" />
        {actions}
      </header>
      {children ? <div className="set-body">{children}</div> : null}
    </section>
  );
}

export function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <label className="set-field">
      <span className="set-label">{label}</span>
      {children}
    </label>
  );
}
