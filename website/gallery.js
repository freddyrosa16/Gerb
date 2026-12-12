const setup = document.querySelector('#setup');
document.querySelectorAll('[data-install]').forEach(button => { button.onclick = () => setup.showModal(); });

const preview = document.querySelector('#preview');
const slides = preview.querySelectorAll('img');
const labels = ['Review edits', 'Read replies', 'Approve changes', 'Start a chat'];
const zoom = document.querySelector('#zoom');
const enlarged = zoom.querySelector('img');
const caption = document.querySelector('output');
const [previous, next] = document.querySelectorAll('figcaption button');
let current = 0;

function updateZoom() {
  enlarged.src = slides[current].src;
  enlarged.alt = slides[current].alt;
}
function move(step) {
  slides[current].hidden = true;
  current = (current + step + slides.length) % slides.length;
  slides[current].hidden = false;
  caption.querySelector('span').textContent = '0' + (current + 1) + ' / 04';
  caption.lastChild.textContent = labels[current];
  if (zoom.open) updateZoom();
  if (!matchMedia('(prefers-reduced-motion: reduce)').matches) {
    const from = { opacity: .4, transform: 'translateX(' + step * 10 + 'px)' };
    (zoom.open ? enlarged : slides[current]).animate([from, { opacity: 1, transform: 'none' }], 260);
  }
}
previous.onclick = () => move(-1);
next.onclick = () => move(1);
preview.onclick = () => {
  updateZoom();
  zoom.showModal();
  zoom.scrollLeft = zoom.scrollWidth * .22;
  zoom.scrollTop = 0;
};
zoom.onclick = () => zoom.close();
for (const surface of [preview, zoom]) {
  let start;
  surface.ontouchstart = e => { start = e.touches.length === 1 ? e.touches[0] : null; };
  surface.ontouchend = e => {
    if (!start || surface.scrollWidth > surface.clientWidth) return;
    const dx = e.changedTouches[0].clientX - start.clientX;
    if (Math.abs(dx) > 45 && Math.abs(dx) > Math.abs(e.changedTouches[0].clientY - start.clientY)) {
      if (e.cancelable) e.preventDefault();
      move(dx < 0 ? 1 : -1);
    }
  };
}
document.addEventListener('keydown', e => {
  if (!e.ctrlKey && !e.altKey && !e.metaKey && !document.querySelector('dialog[open]') && e.key.toLowerCase() === 'd') theme.click();
  if (!gallery.open || setup.open || e.metaKey || e.ctrlKey || e.altKey) return;
  if (e.key === 'ArrowLeft') move(-1);
  if (e.key === 'ArrowRight') move(1);
});

const gallery = document.querySelector('#gallery');

for (const button of document.querySelectorAll('[data-preview]')) {
  button.onclick = () => gallery.showModal();
}
for (const dialog of [gallery, setup]) {
  dialog.addEventListener('click', event => {
    if (event.target === dialog) dialog.close();
  });
}
const theme = document.querySelector('#theme');
theme.onclick = () => {
  const light = document.querySelector('#home').classList.toggle('light');
  theme.setAttribute('aria-label', light ? 'Switch to dark mode' : 'Switch to light mode');
};
