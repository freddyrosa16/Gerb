const setup = document.querySelector('#setup');
document.querySelectorAll('[data-install]').forEach(button => { button.onclick = () => setup.showModal(); });

const models = document.querySelectorAll('.model');
function showTip(active) {
  for (const model of models) {
    const tip = document.getElementById(model.getAttribute('aria-describedby'));
    tip.hidden = model !== active;
    model.setAttribute('aria-expanded', String(!tip.hidden));
    if (tip.hidden) continue;
    const box = model.getBoundingClientRect();
    const left = box.left + (box.width - tip.offsetWidth) / 2;
    tip.style.left = Math.max(8, Math.min(left, innerWidth - tip.offsetWidth - 8)) + 'px';
    const above = box.top - tip.offsetHeight - 6;
    tip.style.top = (above < 8 ? box.bottom + 6 : above) + 'px';
  }
}
for (const model of models) {
  model.onpointerenter = e => { if (e.pointerType === 'mouse') showTip(model); };
  model.onpointerleave = e => { if (e.pointerType === 'mouse') showTip(); };
  model.onfocus = () => { if (model.matches(':focus-visible')) showTip(model); };
  model.onblur = () => showTip();
  model.onclick = e => {
    const toggleOff = e.pointerType === 'touch' && model.getAttribute('aria-expanded') === 'true';
    showTip(toggleOff ? null : model);
  };
}
document.addEventListener('pointerdown', e => { if (!e.target.closest('.model')) showTip(); });
window.addEventListener('scroll', () => showTip(), { passive: true });
window.addEventListener('resize', () => showTip());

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
  if (e.key === 'Escape') showTip();
  if (!gallery.open || setup.open || e.metaKey || e.ctrlKey || e.altKey) return;
  if (e.key === 'ArrowLeft') move(-1);
  if (e.key === 'ArrowRight') move(1);
});

const gallery = document.querySelector('#gallery');
const peek = document.querySelector('#peek');
for (const button of document.querySelectorAll('[data-slide]')) {
  const index = Number(button.dataset.slide);
  button.onclick = () => {
    peek.hidden = true;
    move(index - current);
    gallery.showModal();
  };
  if (!button.classList.contains('row')) continue;
  button.onpointermove = event => {
    if (event.pointerType !== 'mouse') return;
    peek.src = slides[index].src;
    peek.hidden = false;
    peek.style.left = Math.min(event.clientX + 18, innerWidth - 270) + 'px';
    peek.style.top = Math.max(8, event.clientY - 206) + 'px';
  };
  button.onpointerleave = () => { peek.hidden = true; };
}
for (const dialog of [gallery, setup]) {
  dialog.addEventListener('click', event => {
    if (event.target === dialog) dialog.close();
  });
}
