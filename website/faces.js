const faces = [
  'folder', 'globe', 'floppy disk', 'chat bubble',
  'terminal', 'gerbil', 'sleepy document', 'clock',
  'folder with glasses', 'headphones', 'computer', 'disc',
  'calendar', 'document with sunglasses', 'planet', 'pink chat bubble',
];
const round = new Set([1, 3, 5, 7, 9, 11, 14, 15]);
const pile = document.querySelector('#pile');
const toss = document.querySelector('#toss');
const motion = matchMedia('(prefers-reduced-motion: reduce)');
const { Body, Bodies, Engine, Composite, Sleeping } = Matter;
let frame, engine, size, count, index = 0;
let pieces = [];

function setFace(icon, id) {
  icon.style.setProperty('--x', (id % 4) * 100 / 3 + '%');
  icon.style.setProperty('--y', Math.floor(id / 4) * 100 / 3 + '%');
}

function addFace(id, x, y) {
  const square = !round.has(id);
  const side = size * (square ? 1.14 : .99) * (.92 + Math.random() * .16);
  const hit = side * .91;
  const options = { restitution: .45, friction: .45, angle: Math.random() * 1.4 - .7 };
  const body = square
    ? Bodies.rectangle(x, y, hit, hit, { ...options, chamfer: { radius: side / 9 } })
    : Bodies.circle(x, y, hit / 2, options);
  const button = document.createElement('button');
  button.style.width = side + 'px';
  button.setAttribute('aria-label', 'Toss ' + faces[id]);
  const image = document.createElement('span');
  image.className = 'icon';
  setFace(image, id);
  button.append(image);
  pile.append(button);
  Composite.add(engine.world, body);
  pieces.push({ body, button, side });

  let grab, velocity;
  button.onpointerdown = e => {
    if (!e.isPrimary || e.button !== 0) return;
    button.setPointerCapture(e.pointerId);
    grab = { x: e.clientX, y: e.clientY };
    velocity = { x: 0, y: 0 };
    Body.setStatic(body, true);
  };
  button.onpointermove = e => {
    if (!grab || !button.hasPointerCapture(e.pointerId)) return;
    const limit = v => Math.max(-22, Math.min(22, v));
    velocity = { x: limit(e.clientX - grab.x), y: limit(e.clientY - grab.y) };
    grab = { x: e.clientX, y: e.clientY };
    const bounds = pile.getBoundingClientRect();
    Body.setPosition(body, {
      x: Math.max(side / 2, Math.min(pile.clientWidth - side / 2, grab.x - bounds.left)),
      y: Math.max(0, Math.min(pile.clientHeight - side / 2, grab.y - bounds.top)),
    });
    draw();
  };
  button.onlostpointercapture = () => {
    grab = null;
    Body.setStatic(body, false);
    launch(velocity);
  };
  function launch(v) {
    Sleeping.set(body, false);
    Body.setVelocity(body, Math.hypot(v.x, v.y) < 3 ? { x: Math.random() * 12 - 6, y: -19 } : v);
    Body.setAngularVelocity(body, Math.random() * .35 - .175);
    wake();
  }
  button.onkeydown = e => {
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      launch({ x: 0, y: 0 });
    }
  };
  return body;
}

function draw() {
  for (const { button, side, body } of pieces) {
    const x = body.position.x - side / 2;
    const y = body.position.y - side / 2;
    button.style.transform = 'translate3d(' + x + 'px,' + y + 'px,0) rotate(' + body.angle + 'rad)';
  }
}

let last;
function wake() {
  if (frame) return;
  last = performance.now();
  frame = requestAnimationFrame(tick);
}
function tick(now) {
  Engine.update(engine, Math.max(1, Math.min(now - last, 1000 / 60)));
  last = now;
  draw();
  frame = pieces.some(p => !p.body.isSleeping && !p.body.isStatic) ? requestAnimationFrame(tick) : null;
}

function resetPile(enter = false) {
  cancelAnimationFrame(frame);
  frame = null;
  pile.replaceChildren();
  pieces = [];

  engine = Engine.create({ enableSleeping: true });
  const w = pile.clientWidth, h = pile.clientHeight;
  const phone = w <= 600;
  size = Math.min(66, Math.max(41, w / 20), h * .085);
  const clearance = h - document.querySelector('.actions').getBoundingClientRect().bottom + pile.getBoundingClientRect().top;
  const rows = Math.max(1.35, Math.min(phone ? 4.8 : 1.95, clearance / size - 1.05));
  count = Math.ceil(w / size * rows);
  const wall = (x, y, width, height) => Bodies.rectangle(x, y, width, height, { isStatic: true });
  Composite.add(engine.world, [
    wall(w / 2, h + 50 + size * .35, w + 200, 100),
    wall(-50, 0, 100, h * 3), wall(w + 50, 0, 100, h * 3),
  ]);
  const columns = Math.max(1, Math.floor(w / (size * 1.23)));
  for (let i = 0; i < count; i++) {
    // Distribute a partial row across the whole screen too.
    const rowLength = Math.min(columns, count - (i - i % columns));
    const x = (i % columns + .36 + Math.random() * .28) * w / rowLength;
    const y = h - size * (.6 + Math.floor(i / columns) * 1.3 + Math.random() * .4);
    const start = enter && !motion.matches ? y - size * (.8 + Math.random() * 2) : y;
    addFace((i * 7 + Math.floor(i / columns) * 3) % faces.length, x, start);
  }
  // Let the first few collisions resolve before the page appears.
  const steps = motion.matches ? 150 : enter ? 0 : 12;
  for (let i = 0; i < steps; i++) Engine.update(engine, 1000 / 60);
  draw();
  wake();
}

toss.onclick = () => {
  const box = toss.getBoundingClientRect();
  toss.classList.add('tossed');
  if (pieces.length >= count + 8) {
    const first = pieces.shift();
    first.button.remove();
    Composite.remove(engine.world, first.body);
  }
  const bounds = pile.getBoundingClientRect();
  const body = addFace(index, box.left + box.width / 2 - bounds.left, box.top + box.height / 2 - bounds.top);
  Body.setVelocity(body, { x: Math.random() * 14 - 7, y: -9 });
  Body.setAngularVelocity(body, .16);
  wake();
  rotateFace();
};
function rotateFace() {
  index = (index + 1) % faces.length;
  const image = toss.querySelector('.icon');
  setFace(image, index);
  const name = faces[index];
  toss.setAttribute('aria-label', 'Toss ' + name);
  toss.querySelector('b').textContent = name.charAt(0).toUpperCase() + name.slice(1);
  if (!motion.matches) image.animate([{ transform: 'scale(.45) rotate(-16deg)' }, { transform: 'scale(1.12)' }, { transform: 'none' }], 360);
}
setInterval(() => {
  if (!motion.matches && !document.hidden && !toss.matches(':hover,:focus-visible')) rotateFace();
}, 2400);

toss.onpointerleave = () => toss.classList.remove('tossed');
toss.onblur = toss.onpointerleave;
resetPile(true);
window.addEventListener('resize', () => resetPile());
