// Les maquettes : vite build --config maquettes/vite.config.ts, MAQUETTE=cameras (par défaut) ou tracking
// (voir docs/maquettes/build-cameras.mjs, build-tracking.mjs).
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig({
  root: import.meta.dirname,
  base: './',
  plugins: [react()],
  build: { outDir: process.env.MAQUETTE_OUT ?? 'dist', emptyOutDir: true, assetsInlineLimit: 100_000_000, cssCodeSplit: false, rolldownOptions: { input: `${process.env.MAQUETTE ?? 'cameras'}.html`, output: { codeSplitting: false } } },
});
