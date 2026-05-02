#!/usr/bin/env node
// One-shot script: stitch a sprite from the npm package lucide-static.
// Usage:
//   npm install --no-save lucide-static@1
//   node scripts/build-icons.mjs > crates/easy-charles-proxy/src/web/icons.svg
//
// To add a new icon: append to ICONS below, re-run, commit the output.

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));

const ICONS = [
  ['ic-search', 'search'],
  ['ic-filter', 'filter'],
  ['ic-ban', 'ban'],
  ['ic-trash', 'trash-2'],
  ['ic-clipboard', 'clipboard'],
  ['ic-link', 'link'],
  ['ic-terminal', 'terminal'],
  ['ic-code', 'code-2'],
  ['ic-external-link', 'external-link'],
  ['ic-download', 'download'],
  ['ic-star', 'star'],
  ['ic-arrow-down', 'arrow-down-to-line'],
  ['ic-arrow-up', 'arrow-up-to-line'],
  ['ic-chevron-down', 'chevron-down'],
  ['ic-chevron-right', 'chevron-right'],
  ['ic-expand', 'unfold-vertical'],
  ['ic-collapse', 'fold-vertical'],
  ['ic-x', 'x'],
  ['ic-eye', 'eye'],
  ['ic-eye-off', 'eye-off'],
  ['ic-pause', 'pause'],
  ['ic-play', 'play'],
  ['ic-sun', 'sun'],
  ['ic-moon', 'moon'],
  ['ic-plus', 'plus'],
  ['ic-spinner', 'loader-2'],
];

const root = path.resolve(__dirname, '..');
const lucideRoot = path.resolve(root, 'node_modules/lucide-static/icons');

let body = '';
for (const [id, lucideName] of ICONS) {
  const svgPath = path.join(lucideRoot, `${lucideName}.svg`);
  const svg = fs.readFileSync(svgPath, 'utf8');
  const inner = svg.replace(/^<svg[^>]*>/, '').replace(/<\/svg>\s*$/, '');
  body += `    <symbol id="${id}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${inner.trim()}</symbol>\n`;
}

// star-fill is a special variant of star — append separately.
const starSvg = fs.readFileSync(path.join(lucideRoot, 'star.svg'), 'utf8');
const starInner = starSvg.replace(/^<svg[^>]*>/, '').replace(/<\/svg>\s*$/, '').trim();
body += `    <symbol id="ic-star-fill" viewBox="0 0 24 24" fill="currentColor" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${starInner}</symbol>\n`;

const out = `<svg xmlns="http://www.w3.org/2000/svg" hidden style="position:absolute;width:0;height:0">\n  <defs>\n${body}  </defs>\n</svg>\n`;
process.stdout.write(out);
