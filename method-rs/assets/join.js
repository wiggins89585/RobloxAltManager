// Presses Join once, then reports how it went.
(function () {
  const buttons = [...document.querySelectorAll('button')].filter(b => b.offsetParent !== null);
  const label = b => (b.textContent || '').trim();
  if (window.__mJoined && /unable to join/i.test(document.body ? document.body.innerText : '')) return 'refused';
  if (buttons.some(b => /^(pending|join request sent|cancel request)/i.test(label(b)))) return 'pending';
  const join = buttons.find(b => /^join( community| group)?$/i.test(label(b)));
  if (join && !window.__mJoined) { window.__mJoined = true; join.click(); }
  return window.__mJoined ? 'pressed' : 'waiting';
})
