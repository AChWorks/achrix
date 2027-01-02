// SPDX-License-Identifier: MPL-2.0
// Original illustrations and editorial examples for the disposable Theme sites.
const svg=art=>`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 800 540" width="800" height="540">${art}</svg>`
const repeat=(n,draw)=>Array.from({length:n},(_,i)=>draw(i)).join('')
const trail=svg(`
  <defs><linearGradient id="sky" x2="0" y2="1"><stop stop-color="#fac798"/><stop offset="1" stop-color="#fff3cb"/></linearGradient></defs>
  <path fill="url(#sky)" d="M0 0H800V540H0z"/><circle cx="265" cy="202" r="123" fill="#fff7d0"/>
  <path fill="#e38d6b" d="M0 242L190 169 232 193 319 123 368 160 479 80 534 130 594 112 800 230V540H0z"/>
  <path fill="#ae5552" d="M0 146L224 256 323 193 390 223 480 80 439 197 498 162 544 210 702 163 800 165V540H0z"/>
  <path fill="#657477" d="M0 181L288 307 507 228 593 257 800 131V540H0z"/>
  <path fill="#315457" d="M0 335Q400 322 800 197V540H0z"/>
  <path fill="#ffdeaa" d="M522 283Q244 333 438 367T96 540H396Q700 381 478 353T522 283"/>
  <path fill="#153f41" d="M0 248Q285 359 460 394T800 302V540H0z"/>
  <g fill="#102e32">${repeat(31,i=>`<path transform="translate(${i*28} ${i<17?258+i*9:410-(i-17)*7}) scale(${.25+((i*7)%5)*.06})" d="M0 -110L-22 -51H-12L-36 -10H-21L-53 39H53L21 -10H36L12 -51H22z"/>`)}
  <path d="M0 320Q495 555 800 371V540H0z"/></g>
  <path fill="#fbc076" d="M28 540Q95 445 281 431T240 372Q512 427 286 445T157 540z"/>
  <path fill="none" stroke="#63372e" stroke-width="4" d="M111 98q16 -12 31 3q7 -19 28 -19m-2 39q10 -6 17 2q4 -11 17 -10"/>
`)
const planet=svg(`
  <defs><radialGradient id="moon" cx=".23" cy=".22" r=".74"><stop stop-color="#f5efce"/><stop offset=".5" stop-color="#b8a0ff"/><stop offset=".9" stop-color="#473293"/><stop offset="1" stop-color="#161332"/></radialGradient></defs>
  <g fill="#f1e4ff">${repeat(142,i=>`<circle cx="${i*53%783+8}" cy="${i*i*89%517+8}" r="${1+i%3/3}"/>`)}</g>
  <g transform="rotate(-22 385 270)">
    <ellipse cx="385" cy="270" rx="375" ry="142" fill="none" stroke="#cdc9ff" stroke-dasharray="2 7"/>
    <circle cx="385" cy="270" r="196" fill="url(#moon)"/>
    ${repeat(10,i=>`<path d="M${58+i*8} 270a${327-i*8} ${95-i*5} 0 0 0 ${654-i*16} 0" stroke="${i%2?'#c6baff':'#8e80c5'}" stroke-width="${i===6?9:2}" fill="none"/>`)}
    <circle cx="678" cy="361" r="13" fill="#d1f695"/>
  </g>`)
const prints=[
  '<rect fill="#f44521" width="800" height="540"/>'+repeat(7,i=>`<circle cx="${57+i*110}" cy="270" r="227" fill="#151721" stroke="#f44521" stroke-width="10"/>`),
  '<rect fill="#ffd970" width="800" height="540"/>'+repeat(12,i=>`<ellipse transform="rotate(${i*15} 400 270)" cx="400" cy="270" rx="293" ry="83" fill="#404eea"/>`)+'<circle cx="400" cy="270" r="75" fill="#ffd970"/>',
  '<rect fill="#afa2dd" width="800" height="540"/>'+repeat(10,i=>`<path d="M${i*83-280} 540l390 -540h62l-390 540z" fill="#113a2a"/>`)
].map(svg)

module.exports=[
  {key:'rah',title:'راه‌نامه',label:'یادداشت‌های سفر در ایران',lang:'fa',art:[trail],
    stories:[
      ['صبح در دامنه‌های البرز','پیش از بیدار شدن روستا، مسیر باریک کنار رود را به سوی خط‌الرأس دنبال کردیم.','نور از پشت قله آرام پیش می‌آمد. کنار چشمه ایستادیم تا رنگ آسمان روی صخره‌های خیس جابه‌جا شود.'],
      ['صدای آب در کوچه‌باغ','یک عصر آرام در کوچه‌باغ‌های نیشابور.','از دیوار کاهگلی که گذشتیم، صدای جوی آب بلندتر شد. سایهٔ شاخه‌ها روی خاک می‌لرزید.'],
      ['مه روی گردنهٔ حیران','یک جادهٔ مه‌آلود میان جنگل و چمنزار.','پایین گردنه هوا صاف بود. با هر پیچ، چمنزارها بیشتر پشت مه پنهان می‌شدند.']
    ],
    layout:`{{ listing.header }}<div class="notes">{% for item in entries %}
      <a href="{{ item.url }}">{% if loop.first %}<img src="{{ assets['assets/0.svg'] }}" alt="">{% endif %}
      <div><small>{{ "روایت تازه" if loop.first else "سفرنامه" }}</small><h2>{{ item.title }}</h2><p>{{ item.description }}</p>
      {% if loop.first %}<strong>ادامهٔ سفر ←</strong>{% endif %}</div></a>{% endfor %}</div>`,
    css:`body{color:#123f3c;background:#fbf6ea;font:21px/1.65 Vazirmatn,"FreeSerif",serif}
    header{border-bottom:1px solid #b9bfae}header a{font-weight:bold}
    main h1{font-size:clamp(40px,6vw,76px);line-height:1.2}.notes{display:grid;gap:30px;grid-template-columns:1fr 1fr;padding-block:25px}
    .notes a:first-child{grid-column:1/-1;display:flex;gap:5%;align-items:center;flex-direction:row-reverse}
    .notes img{width:53%;border-radius:85px 4px 4px}.notes a:first-child h2{font-size:clamp(36px,4vw,60px);line-height:1.3}
    .notes a+a{border-top:1px solid #b9bfae;padding-top:20px}small{color:#944022}strong{display:inline-block;border-bottom:2px solid #ea8553}
    p{margin:8px 0 20px}
    @media(max-width:700px){.notes{display:block;padding-top:20px}.notes a,.notes a:first-child{display:block;margin-bottom:24px}.notes img{width:100%;margin-bottom:15px}}`},
  {key:'orbit',title:'Far Side',label:'A field guide to the night sky',lang:'en',art:[planet],
    stories:[
      ['Saturn at dusk','Sketching the tilt of the rings from a garden in winter.','At low magnification the planet looked like a grain of rice. A second eyepiece revealed a thin dark line beneath the rings.'],
      ['The edge of night','A pencil study of a waxing moon.','We started with the shadows. The brightest peaks stood just beyond the curve of the terminator.'],
      ['Two points of light','Finding a double star above the rooftops.','We let the telescope cool on the balcony. A single trembling dot resolved into two steady specks.']
    ],
    layout:`<div class="sky">{{ listing.header }}<img src="{{ assets['assets/0.svg'] }}" alt=""></div>
      <section class="log"><b>Observation log</b>{% for item in entries %}<a href="{{ item.url }}">
      <small>0{{ loop.index }}</small><div><h2>{{ item.title }}</h2><p>{{ item.description }}</p></div><span aria-hidden="true">↗</span></a>{% endfor %}</section>`,
    css:`body{background:#111125;color:#efedf9;font:17px/1.4 Arial,sans-serif}
    header,small,b{font:14px/1.6 monospace;text-transform:uppercase;letter-spacing:.08em;color:#cff596}
    header a:before{content:'✳ ';font-size:24px}.home{display:grid;grid-template-columns:minmax(0,1.1fr) minmax(0,1fr);align-items:center;gap:22px 6%;padding-block:3vw 0}
    .sky{display:flex;flex-direction:column-reverse}.sky h1{font-size:clamp(74px,10vw,142px);line-height:1;letter-spacing:-.06em;font-weight:500}
    .log a{border-top:1px solid #4a4761;display:flex;gap:22px;align-items:center;padding:26px 0}.log b{display:block;margin-bottom:20px}
    .log small,.log span{flex-shrink:0}.log span{margin-left:auto;color:#cff596;font-size:26px}p{margin:6px 0;color:#c4c1df}h2{font-weight:500}
    @media(max-width:760px){.home{display:block}.log{margin-top:40px}header{letter-spacing:0;font-size:12px}}`},
  {key:'folio',title:'Overprint',label:'Notes from the print studio',lang:'en',art:prints,
    stories:[
      ['Rhythm in black','Making a single plate do the work of seven.','The first impression sat at the edge of the paper. Each pass moved the sheet a finger’s width to the left.'],
      ['Petals in rotation','A workshop in turning one shape into twelve.','We pinned the paper at the centre. A graphite tick on the table showed us where to stop the next turn.'],
      ['Cut on the bias','A study of stripes, tape and negative space.','We pulled the tape while the ink was still wet. The stripe at the edge broke into a fringe of tiny green lines.']
    ],
    layout:`{{ listing.header }}<div class="prints">{% for item in entries %}<a href="{{ item.url }}">
      <img src="{{ assets['assets/' ~ (loop.index0 % 3) ~ '.svg'] }}" alt=""><small>Plate / 0{{ loop.index }}</small>
      <h2>{{ item.title }}</h2><p>{{ item.description }}</p></a>{% endfor %}</div>`,
    css:`body{background:#f6f3e8;color:#151515;font:18px/1.35 'Liberation Serif',serif}
    header,small{font:700 14px/1.2 Arial,sans-serif;text-transform:uppercase}header{border-bottom:2px solid}
    header a:before{content:'✹ ';color:#e03416;font-size:27px}
    main h1{font:900 clamp(48px,15vw,194px)/1 Arial,sans-serif;letter-spacing:-.05em;margin-bottom:4vw}
    .prints{display:grid;grid-template-columns:repeat(3,1fr);gap:2%}.prints img{margin-bottom:16px}
    small{font:13px monospace}h2{font:700 30px/1.1 Arial,sans-serif;letter-spacing:-.03em;margin-top:12px}
    p{margin-top:.4em}@media(max-width:735px){.prints{grid-template-columns:1fr;gap:16px}.prints img{margin-bottom:6px}}`}
]
