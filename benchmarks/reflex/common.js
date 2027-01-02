// Shared by the reflex test games: canvas setup, start on click or space, and results in
// document.title so a test can read them.
const W = 800, H = 440;
const canvas = document.getElementById('c');
const g = canvas.getContext('2d');
const game = { running: false, over: false, start: 0, name: 'game', mouse: { x: 0, y: 0, down: false } };
// On a phone a swipe must reach the game, not scroll the page, and the whole game must fit.
canvas.style.touchAction = 'none';
const fit = () => {
  const k = Math.min(1, innerWidth / W, innerHeight / H);
  canvas.style.width = W * k + 'px';
  canvas.style.height = H * k + 'px';
};
addEventListener('resize', fit);
fit();
// Held upright, the screen is a black surround with the game in it, as a phone game is.
if (innerHeight > innerWidth) document.body.style.background = '#000';

function point(e) {
  const r = canvas.getBoundingClientRect();
  return { x: (e.clientX - r.left) * W / r.width, y: (e.clientY - r.top) * H / r.height };
}
function report(state, values) {
  document.title = `bua-${game.name} ${state} ` + Object.entries(values).map(([k, v]) => `${k}=${v}`).join(' ');
  // Served to another device, the title cannot be read from here: the server's log gets it.
  if (location.protocol.startsWith('http')) fetch('/log?' + encodeURIComponent(document.title)).catch(() => {});
}
function finish(values) {
  game.running = false;
  game.over = true;
  report('done', values);
}
function begin() {
  if (game.running || game.over) return false;
  game.running = true;
  game.start = performance.now();
  report('running', {});
  return true;
}
function setup(name, hooks) {
  game.name = name;
  report('ready', {});
  canvas.addEventListener('pointerdown', e => {
    e.preventDefault();
    canvas.setPointerCapture(e.pointerId);
    const p = point(e);
    game.mouse = { ...p, down: true };
    if (begin()) { hooks.start?.(); return; }
    if (game.running) hooks.down?.(p);
  });
  canvas.addEventListener('pointermove', e => {
    const p = point(e), from = game.mouse;
    game.mouse = { ...p, down: from.down };
    if (game.running) hooks.move?.(from, game.mouse);
  });
  addEventListener('pointerup', () => { game.mouse.down = false; });
  addEventListener('keydown', e => {
    if (e.code === 'Space') { e.preventDefault(); if (begin()) hooks.start?.(); }
    if (game.running) hooks.key?.(e.code);
  });
  let last = performance.now();
  const frame = now => {
    const dt = Math.min(50, now - last) / (1000 / 60);
    last = now;
    if (game.running) hooks.step?.(dt, now - game.start);
    hooks.draw(now);
    // A phone does not show the title: the page says the game is over.
    if (game.over) hint('Game over: ' + document.title.replace(/^bua-\S+ done /, ''));
    requestAnimationFrame(frame);
  };
  requestAnimationFrame(frame);
}
function hint(text) {
  g.fillStyle = '#888';
  g.font = '18px sans-serif';
  g.textAlign = 'center';
  g.fillText(text, W / 2, H / 2);
}
