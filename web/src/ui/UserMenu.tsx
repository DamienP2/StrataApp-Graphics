import { ChevronDown, Keyboard, LayoutGrid, LogOut } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { t, tc } from '../i18n';
import { openShortcuts } from '../operator/ShortcutsOverlay';
import { cockpitUrl, levelOf, useApp } from '../store';

/**
 * The account in a top bar: the avatar (with the name when `named`), and its
 * menu — keyboard shortcuts, back to the Core, sign out (the language and
 * the theme come with the account, chosen in Strata Core).
 */
export function UserMenu({ named }: { named?: boolean }) {
  const user = useApp((s) => s.auth?.user);
  const [open, setOpen] = useState(false);
  const wrap = useRef<HTMLDivElement>(null);
  const btn = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    // The first entry, for the keyboard.
    menu.current?.querySelector<HTMLElement>('button, a')?.focus();
    const down = (e: PointerEvent) => !wrap.current?.contains(e.target as Node) && setOpen(false);
    window.addEventListener('pointerdown', down);
    return () => window.removeEventListener('pointerdown', down);
  }, [open]);

  if (!user) return null;
  const name = user.displayName || user.username;
  const initial = name.slice(0, 1).toUpperCase();
  const shut = (focus = true) => {
    setOpen(false);
    if (focus) btn.current?.focus();
  };
  const onKey = (e: React.KeyboardEvent) => {
    const items = [...(menu.current?.querySelectorAll<HTMLElement>('button, a') ?? [])];
    const at = items.indexOf(document.activeElement as HTMLElement);
    if (e.key === 'Escape') (e.preventDefault(), e.stopPropagation(), shut());
    else if (e.key === 'ArrowDown') (e.preventDefault(), items[(at + 1) % items.length]?.focus());
    else if (e.key === 'ArrowUp') (e.preventDefault(), items[(at - 1 + items.length) % items.length]?.focus());
    else if (e.key === 'Home') (e.preventDefault(), items[0]?.focus());
    else if (e.key === 'End') (e.preventDefault(), items[items.length - 1]?.focus());
    else if (e.key === 'Tab') shut(false);
  };

  return (
    <div className="ux1-user" ref={wrap}>
      <button
        ref={btn}
        className={`ux1-user-btn ${named ? 'named' : ''} ${open ? 'on' : ''}`}
        aria-haspopup="menu"
        aria-expanded={open}
        title={`${name} · ${tc('role', levelOf(user))}`}
        onClick={() => setOpen(!open)}
        onKeyDown={(e) => e.key === 'ArrowDown' && (e.preventDefault(), setOpen(true))}
      >
        <span className="avatar">{initial}</span>
        {named && (
          <>
            <span className="user-name">{name}</span>
            <ChevronDown size={13} />
          </>
        )}
      </button>
      {open && (
        <div ref={menu} className="menu ux1-umenu" role="menu" aria-label={name} onKeyDown={onKey}>
          <div className="ux1-who">
            <span className="avatar">{initial}</span>
            <span>
              <b>{name}</b>
              <small>{tc('role', levelOf(user))}</small>
            </span>
          </div>
          <div className="menu-sep" />
          <button
            className="ux1-mi"
            role="menuitem"
            onClick={() => {
              shut(false);
              openShortcuts();
            }}
          >
            <Keyboard size={14} /> {t('Keyboard shortcuts')}
            <kbd className="ux1-cap">?</kbd>
          </button>
          <a className="ux1-mi" role="menuitem" href={cockpitUrl()}>
            <LayoutGrid size={14} /> Strata Core
          </a>
          <div className="menu-sep" />
          <a className="ux1-mi danger" role="menuitem" href={cockpitUrl(true)}>
            <LogOut size={14} /> {t('Sign out')}
          </a>
        </div>
      )}
    </div>
  );
}
