import type { Lesson } from '../../types';
import { t, tc } from '../../../i18n';
import { onPage, shown, withText } from '../../probe';

/** Unsaved changes on the page (its bar « Discard / Apply »). */
const dirty = () => !!shown('.save-bar.show');

/** admin › integrations. */
export const lessons: Lesson[] = [
  {
    id: 'admin.integrations.data-source',
    cat: 'admin',
    chapter: 'integrations',
    title: { fr: 'Connecteur de données', en: 'Data connector' },
    setup: { kind: 'page', path: '/data' },
    steps: [
      {
        say: { fr: 'Les sources partagées par tous les projets. Cliquez + : nouvelle source.', en: 'The sources all projects share. Click +: new source.' },
        at: () => shown(`.lib-nav-section .icon-btn[title="${t('New data source')}"]`),
        done: () => !!shown('.kind-picker'),
      },
      {
        say: { fr: 'Son type : JSON, CSV ou Google Sheet, RSS, XML… ou Push. Cliquez-en un.', en: 'Its type: JSON, CSV or Google Sheet, RSS, XML… or Push. Click one.' },
        at: '.kind-picker',
        done: { click: '.kind-picker button' },
      },
      {
        say: { fr: 'Tester lit la source une fois et montre ses lignes.', en: 'Test reads the source once and shows its rows.' },
        at: () => withText('.set-card header .btn', t('Test')),
        done: 'next',
      },
      {
        say: { fr: 'Ici, Annuler : rien n’est créé.', en: 'Here, Cancel: nothing is created.' },
        at: '.settings-head .btn:not(.primary):not(.danger)',
        done: () => !shown('.kind-picker'),
      },
    ],
  },
  {
    id: 'admin.integrations.premiere',
    cat: 'admin',
    chapter: 'integrations',
    title: { fr: 'Panneau Premiere Pro', en: 'Premiere Pro panel' },
    setup: { kind: 'page', path: '/system/api' },
    steps: [
      {
        say: { fr: 'Ce bouton télécharge le panneau, déjà réglé sur ce serveur.', en: 'This button downloads the panel, already set to this server.' },
        at: () => shown('.api-tools a.btn'),
        done: 'next',
      },
      {
        say: { fr: 'Décompressez-le, lancez son script d’installation. Puis Premiere : Fenêtre › Extensions › Strata.', en: 'Unzip it, run its install script. Then Premiere: Window › Extensions › Strata.' },
        at: () => shown('.api-tools a.btn'),
        done: 'next',
      },
      {
        say: { fr: 'Le panneau demande une clé d’API. Cliquez Clés d’API.', en: 'The panel asks for an API key. Click API keys.' },
        at: () => withText('.sys-page .lib-nav-item', t('API keys')),
        done: () => onPage(/^\/system\/keys/),
      },
    ],
  },
  {
    id: 'admin.integrations.tracking',
    cat: 'admin',
    chapter: 'integrations',
    title: { fr: 'Caméras', en: 'Cameras' },
    setup: { kind: 'page', path: '/cameras' },
    steps: [
      {
        say: { fr: 'Caméras : cliquez +.', en: 'Cameras: click +.' },
        at: () => shown('.cam-list-head .icon-btn') ?? shown('.cam-empty .btn'),
        done: dirty,
      },
      {
        say: { fr: 'Image : la source de la caméra, son type et, pour une tourelle, le pilotage VISCA (joystick, zoom, position de repos).', en: 'Picture: the camera’s source, its type and, for a head, VISCA control (joystick, zoom, home position).' },
        at: () => shown('.cam-inspector .dd-btn'),
        done: 'next',
      },
      {
        say: { fr: 'Tracking : le protocole et le système trouvé sur le réseau (OpenTrackIO ou FreeD), sinon Manuel. En dessous : ce qui arrive.', en: 'Tracking: the protocol and the system found on the network (OpenTrackIO or FreeD), else Manual. Below: what comes in.' },
        at: () => withText('.cam-main .oc-tabs button', tc('camera', 'Tracking')),
        done: 'next',
      },
      {
        say: { fr: 'Masque : comment la caméra découpe les personnes (pour tous les projets), son plateau vide et ce qui passe devant les graphiques.', en: 'Mask: how the camera cuts the people out (for every project), its empty set and what passes in front of the graphics.' },
        at: () => withText('.cam-main .oc-tabs button', tc('mask', 'Mask')),
        done: 'next',
      },
      {
        say: { fr: 'Abandonner : rien n’est changé.', en: 'Discard: nothing changes.' },
        at: '.save-bar.show .btn:not(.primary)',
        done: () => !dirty(),
      },
    ],
  },
];
