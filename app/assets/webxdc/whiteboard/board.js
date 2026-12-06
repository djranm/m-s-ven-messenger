'use strict';

const canvas = document.querySelector('canvas');
const status = document.querySelector('[role=status]');
const ctx = canvas.getContext('2d');
const strokes = [];
const scale = 1000;
const maxStrokes = 512;
const maxCoordinates = 256;
let active = null;
let ready = false;
let busy = false;

function record(update) {
  const points = update.payload?.stroke;
  if (strokes.length >= maxStrokes || !Array.isArray(points) ||
      points.length < 2 || points.length > maxCoordinates || points.length % 2 ||
      !points.every(n => Number.isInteger(n) && n >= 0 && n <= scale)) return;
  strokes.push(points.slice());
  if (strokes.length === maxStrokes) status.textContent = 'This whiteboard is full.';
  paint();
}

function line(points) {
  const x = n => n * canvas.width / scale;
  const y = n => n * canvas.height / scale;
  ctx.beginPath();
  if (points.length === 2) {
    ctx.arc(x(points[0]), y(points[1]), 2, 0, 2 * Math.PI);
    ctx.fill();
    return;
  }
  ctx.moveTo(x(points[0]), y(points[1]));
  for (let i = 2; i < points.length; i += 2) ctx.lineTo(x(points[i]), y(points[i + 1]));
  ctx.stroke();
}

function paint() {
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  ctx.lineWidth = 4;
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  ctx.strokeStyle = ctx.fillStyle = '#1a3c66';
  strokes.forEach(line);
  if (active) line(active.points);
}

function addPoint(event) {
  const bounds = canvas.getBoundingClientRect();
  const coord = (base, size) => Math.round(Math.max(0, Math.min(1, base / size)) * scale);
  const x = coord(event.clientX - bounds.left, bounds.width);
  const y = coord(event.clientY - bounds.top, bounds.height);
  const p = active.points;
  if (p[p.length - 2] === x && p[p.length - 1] === y) return;
  if (p.length === maxCoordinates) p.splice(p.length - 2, 2, x, y);
  else p.push(x, y);
  paint();
}

canvas.addEventListener('pointerdown', event => {
  if (!ready || busy || active || event.button !== 0 || strokes.length >= maxStrokes) return;
  canvas.setPointerCapture(event.pointerId);
  active = {id: event.pointerId, points: []};
  addPoint(event);
});
canvas.addEventListener('pointermove', event => {
  if (active?.id === event.pointerId) addPoint(event);
});
canvas.addEventListener('pointercancel', event => {
  if (active?.id !== event.pointerId) return;
  active = null;
  paint();
});
canvas.addEventListener('pointerup', async event => {
  if (active?.id !== event.pointerId) return;
  addPoint(event);
  const points = active.points;
  active = null;
  busy = true;
  try {
    await window.webxdc.sendUpdate({payload: {stroke: points}}, '');
  } catch (_) {
    status.textContent = 'Could not send this stroke.';
  } finally {
    busy = false;
    paint();
  }
});

if (window.webxdc) {
  Promise.resolve(window.webxdc.setUpdateListener(record, 0)).then(() => {
    ready = true;
  }).catch(() => { status.textContent = 'Could not load the whiteboard.'; });
} else {
  status.textContent = 'This package requires a webxdc host.';
}
