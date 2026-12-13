#!/usr/bin/env node
// Render the SVG master and package the same artwork for Windows and the web.
const fs = require('node:fs/promises');
const path = require('node:path');
const sharp = require('sharp');

const root = path.resolve(__dirname, '../..');
const brand = path.join(root, 'assets/brand');
const site = path.join(root, 'site/assets');
const sizes = [16, 20, 24, 32, 40, 48, 64, 128, 192, 256, 512, 1024];

async function png(svg, size) {
  return sharp(Buffer.from(svg), { density: 384 }).resize(size, size).png().toBuffer();
}

function ico(frames) {
  const header = Buffer.alloc(6 + frames.length * 16);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(frames.length, 4);
  let offset = header.length;
  frames.forEach(({ size, data }, index) => {
    const entry = 6 + index * 16;
    header[entry] = size === 256 ? 0 : size;
    header[entry + 1] = header[entry];
    header.writeUInt16LE(1, entry + 4);
    header.writeUInt16LE(32, entry + 6);
    header.writeUInt32LE(data.length, entry + 8);
    header.writeUInt32LE(offset, entry + 12);
    offset += data.length;
  });
  return Buffer.concat([header, ...frames.map(frame => frame.data)]);
}

const ink = '#1B1C19';
const paper = '#FAF9F2';
const orange = '#FC4B15';
const svg = (w, h, content) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${w} ${h}" width="${w}" height="${h}" role="img">
  <title>Discodex — Beacon</title>
  ${content}
</svg>\n`;

function preview(mark, word, icon) {
  const at = (art, x, y, scale) =>
    `<g transform="translate(${x} ${y}) scale(${scale})">${art}</g>`;
  const row = (art, y) => [96, 64, 48, 32, 24, 16].map((s, i) =>
    at(art, 785 + i * 96 - s / 2, y - s / 2, s / 256)).join('');
  const clean = art => art.replace(/ id="[^"]+"/g, '');
  const body = clean(mark);
  const type = clean(word);
  const reverse = body.replaceAll(ink, paper);
  return svg(1400, 850, `<rect width="1400" height="850" fill="${paper}"/>
  <rect y="380" width="1400" height="320" fill="${ink}"/>
  <g font-family="Segoe UI, Arial, sans-serif">
    <g font-size="18" letter-spacing="2" fill="${ink}">
      <text x="75" y="72">DISCODEX / BEACON</text>
      <text x="1325" y="72" text-anchor="end">LIVE AGENT MONITOR</text>
    </g>
    <path d="M75 104H1325" stroke="#CBCAC4"/>
    ${at(body+type, 70, 171, .49)}
    ${at(reverse+type.replaceAll(ink, paper), 70, 477, .49)}
    ${row(clean(icon), 234)}
    ${row(reverse, 540)}
    <g font-size="15" text-anchor="middle">
      ${[96,64,48,32,24,16].map((s,i) => `<text x="${785+i*96}" y="318" fill="#605F5B">${s} px</text><text x="${785+i*96}" y="624" fill="#CDCCC6">${s} px</text>`).join('')}
    </g>
    ${[["Signal orange",orange],["Charcoal",ink],["Ivory",paper]].map(([name,color],i) =>
      `<g transform="translate(${80+i*440} 775)"><circle r="15" cx="15" fill="${color}" stroke="${i===2?'#BCBCB5':color}"/><text x="50" y="7" font-size="21" fill="${ink}">${name}   ${color}</text></g>`).join('')}
  </g>`);
}

async function main() {
  // The approved lockup contains the vector mark and outlined Geist lettering.
  const master = await fs.readFile(path.join(brand, 'discodex-horizontal.svg'), 'utf8');
  const group = id => master.match(new RegExp(`<g id="${id}"[^>]*>[^]*?</g>`))[0];
  const mark = group('symbol');
  const word = group('wordmark');
  const reverse = mark.replaceAll(ink, paper);
  // Extend the ivory backing slightly past the lower edge to keep
  // the body visible on both dark and light taskbars and browser tabs.
  const outline = 'M8 64H248V80A16 16 0 0 0 232 96V152A72 72 0 0 1 160 224H96A72 72 0 0 1 24 152V96A16 16 0 0 0 8 80Z';
  const backing = `<path fill="${paper}" d="${outline}"/>`;
  const icon = backing + '\n  ' + mark;
  const square = art => svg(256, 256, art);
  const stacked = svg(980, 742, `<g transform="translate(202 -48) scale(2.25)">${mark}</g>
  <g transform="translate(-280 492)">${word}</g>`);
  const variants = {
    'mark': square(mark),
    'on-dark': square(reverse),
    'icon': square(icon),
    'mono-dark': square(mark.replaceAll(orange, ink)),
    'mono-light': square(mark.replaceAll(orange, paper).replaceAll(ink, paper)),
    'horizontal-dark': master.replaceAll(ink, paper),
    'stacked': stacked,
    'stacked-dark': stacked.replaceAll(ink, paper),
    'wordmark': svg(978, 208, `<g transform="translate(-280 -24)">${word}</g>`),
  };
  for (const [name, data] of Object.entries(variants)) {
    await fs.writeFile(path.join(brand, `discodex-${name}.svg`), data);
  }
  // Align the top rail to two whole pixels in the smallest ICO frame.
  const small = variants.icon.replaceAll('M8 40H248', 'M8 32H248');
  const images = new Map();
  for (const size of sizes) {
    const data = await png(size === 16 ? small : variants.icon, size);
    images.set(size, data);
    await fs.writeFile(path.join(brand, `discodex-${size}.png`), data);
  }
  await fs.writeFile(path.join(brand, 'discodex-on-dark-64.png'), await png(variants['on-dark'], 64));
  const frames = sizes => ico(sizes.map(size => ({ size, data: images.get(size) })));
  await fs.writeFile(path.join(root, 'assets/discodex.ico'), frames([16,20,24,32,40,48,64,128,256]));
  await fs.writeFile(path.join(site, 'favicon.ico'), frames([16,32,48,64]));
  for (const size of [64,192,256]) {
    await fs.writeFile(path.join(site, `discodex-${size}.png`), images.get(size));
  }
  await fs.writeFile(path.join(site, 'discodex.svg'), variants.mark);
  await fs.writeFile(path.join(site, 'discodex-on-dark.svg'), variants['on-dark']);
  await fs.writeFile(path.join(site, 'discodex-mono.svg'), variants['mono-dark']);
  const card = svg(1200, 630, `<rect width="1200" height="630" fill="${paper}"/>
  <g transform="translate(100 170) scale(.8)">${mark}${word}</g>
  <text x="600" y="435" text-anchor="middle" font-family="Segoe UI, Arial, sans-serif" font-size="38" fill="${ink}">Live AI agent tracking for Windows</text>`);
  await sharp(Buffer.from(card)).png().toFile(path.join(site, 'og-card.png'));
  const sheet = preview(mark, word, icon);
  await fs.writeFile(path.join(brand, 'preview.svg'), sheet);
  await sharp(Buffer.from(sheet)).png().toFile(path.join(brand, 'preview.png'));
  console.log('Built Beacon artwork, preview, PNG sizes, Windows icon and site icons.');
}

main().catch(error => { console.error(error); process.exitCode = 1; });
