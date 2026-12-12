const mascot = document.querySelector('#mascot');
const track = mascot.parentElement;
let drag;

// Keep the center clear for the download. A click hops to the opposite end.
function perch(left) {
  mascot.classList.toggle('left', left);
  mascot.style.removeProperty('left');
  if (!matchMedia('(prefers-reduced-motion: reduce)').matches) {
    mascot.animate([
      { translate: '0 0' }, { translate: '0 -15%', offset: .42 }, { translate: '0 0' },
    ], { duration: 420, easing: 'ease-in-out' });
  }
}

mascot.onpointerdown = event => {
  if (!event.isPrimary || event.button !== 0) return;
  mascot.setPointerCapture(event.pointerId);
  drag = { start: event.clientX, offset: event.clientX - mascot.getBoundingClientRect().left };
};
mascot.onpointermove = event => {
  if (!drag || !mascot.hasPointerCapture(event.pointerId)) return;
  if (!drag.moved && Math.abs(event.clientX - drag.start) < 5) return;
  drag.moved = true;
  mascot.classList.add('dragging');
  const x = event.clientX - track.getBoundingClientRect().left - drag.offset;
  mascot.style.left = Math.max(0, Math.min(x, track.clientWidth - mascot.offsetWidth)) + 'px';
};
mascot.onlostpointercapture = () => {
  mascot.classList.remove('dragging');
  if (drag?.moved) perch(mascot.offsetLeft + mascot.offsetWidth / 2 < track.clientWidth / 2);
};
mascot.onclick = event => {
  if (!event.detail || !drag?.moved) perch(!mascot.classList.contains('left'));
  drag = null;
};
