// SPDX-License-Identifier: MIT
import {mark} from './artwork.mjs';
import {lettering} from './lettering.mjs';

// A curved baseline suggests an open spread. Keep a narrow outline on the
// white paper so the fold stays visible in both Explorer themes.
const sheet = 'M52 8H174Q182 8 188 14L220 46Q226 52 226 60V224Q226 246 204 246H52Q30 246 30 224V30Q30 8 52 8Z';
const fold = 'M174 8Q182 8 188 14L220 46Q226 52 226 60Q226 53 216 53H197Q181 53 181 37V18Q181 8 174 8Z';
const gradient = (id, stops, x = '60%', y = '100%') =>
  '<linearGradient id="' + id + '" x2="' + x + '" y2="' + y + '">' +
  stops.map(([offset, color, alpha = 1]) =>
    '<stop offset="' + offset + '" stop-color="' + color + '" stop-opacity="' + alpha + '"/>'
  ).join('') + '</linearGradient>';

export function icon(f, size = 256) {
  const {label, light, mid, deep} = f;
  const tiny = size <= 20, small = size <= 32, compact = size <= 48;
  const rim = tiny ? 9 : small ? 6 : compact ? 4 : 2;
  // Blocky marks use less space next to the dog-ear than round ones.
  const square = ['pptx','htm','fbz','gif','bmp','webp','tif','tiff','svg','ttc','otc','7z'].includes(f.id);
  const scale = tiny ? 1.21 : small ? (square ? .92 : 1) : (square ? .85 : .94);
  const center = tiny ? 106 : small ? 85 : square ? 92 : 89;
  const top = tiny ? 196 : small ? 145 : compact ? 149 : 154;
  const curve = tiny ? 8 : small ? 4 : 10;
  const band = 'M30 '+top+'Q80 '+(top-3)+' 128 '+(top+curve)+
    'Q176 '+(top-3)+' 226 '+top+'V224Q226 246 204 246H52Q30 246 30 224Z';
  // Snap cap height to a physical pixel to keep fine counters open.
  const snap = value => Math.round(value * size / 256) * 256 / size;
  const labelHeight = snap(small ? 58 : compact ? 53 : 44);
  const labelTop = snap(small ? 165 : compact ? 172 : 180);
  const labelWidth = small ? 178 : compact ? 170 : 161;
  const text = tiny ? '' : lettering(label,labelTop,labelHeight,labelWidth,compact ? 6 : 5);
  const paper = gradient('sheet',[[0,'#fff'],[.57,'#fcfdff'],[1,'#e0e8f4']], '30%');
  const shades = gradient('ink', [[0,small ? mid : light],[.52,mid],[1,deep]]) +
    gradient('pale', [[0,light,.21],[1,mid,.32]]) +
    gradient('band', [[0,mid],[.15,mid],[1,deep]],'67%','85%') +
    gradient('fold', [[0,'#fff'],[1,light,.52]],'25%');
  const shadow = compact ? '' : [1,2,3,4,5,6,7].map(n =>
    '<path d="'+sheet+'" transform="translate(0 '+n+')" fill="#263d5b" opacity="'+(.08-.01*n).toFixed(2)+'"/>'
  ).join('');
  return `<svg xmlns="http://www.w3.org/2000/svg" width="256" height="256" viewBox="0 0 256 256" role="img" aria-label="EXReader ${label}">
<title>EXReader · ${label}</title>
<defs>${paper}${shades}</defs>
${shadow}
<path d="${sheet}" fill="url(#sheet)" stroke="${tiny ? '#8695a8' : '#b0bdcc'}" stroke-width="${rim}"/>
<path d="${fold}" transform="translate(-2 3)" fill="#102642" opacity=".12"/>
<path d="${fold}" fill="url(#fold)" stroke="${mid}" stroke-opacity=".28" stroke-width="${rim}"/>
<g transform="translate(128 ${center}) scale(${scale}) translate(-60 -50)">${mark(f,small)}</g>
<path d="${band}" fill="url(#band)" stroke="${deep}" stroke-width="${rim}" stroke-opacity=".65"/>
<path d="${band}" fill="${deep}" opacity=".22"/>
<path d="M30 ${top}Q80 ${top-3} 128 ${top+curve}Q176 ${top-3} 226 ${top}V${top+4}Q170 ${top+4} 128 ${top+curve+6}Q86 ${top+4} 30 ${top+4}Z" fill="#fff" opacity=".16"/>
${text}
</svg>\n`;
}
