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
    title: { fr: 'Tracking', en: 'Tracking' },
    setup: { kind: 'page', path: '/tracking' },
    steps: [
      {
        say: { fr: 'Caméras : cliquez +.', en: 'Cameras: click +.' },
        at: () => shown('.trk-page .lib-nav-section .icon-btn') ?? shown('.tk-empty .btn'),
        done: dirty,
      },
      {
        say: { fr: 'Image : l’entrée vidéo de la caméra, et le retard réglé au mélangeur.', en: 'Picture: the camera’s video input, and the delay set at the mixer.' },
        at: () => shown('.trk-page .set-body .dd-btn'),
        done: 'next',
      },
      {
        say: { fr: 'Position : cliquez le système de tracking trouvé sur le réseau (OpenTrackIO ou FreeD). Sinon : Manuel. Pilotage : la tourelle en VISCA.', en: 'Position: click the tracking system found on the network (OpenTrackIO or FreeD). Else: Manual. Head control: the head over VISCA.' },
        at: () => shown('.tk2-found') ?? withText('.tk2-fold', t('Manual')) ?? withText('.sys-tabs button', t('Position')),
        done: 'next',
      },
      {
        say: { fr: 'Découpe : le plateau vide de la caméra (balayé à la main ou par la tourelle en VISCA) et ce qui passe devant. Le tracking, la méthode et ses réglages se choisissent dans l’éditeur, pour tout le projet (Tous les modèles).', en: 'Cut out: the camera’s empty set (swept by hand or by the head over VISCA) and what passes in front. The tracking, the method and its settings are chosen in the Designer, for the whole project (All templates).' },
        at: () => shown('.tk2-used') ?? withText('.sys-tabs button', tc('trkview', 'Cut out')),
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
