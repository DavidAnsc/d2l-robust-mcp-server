// Download one attachment inside Gmail's page: arguments are the message id, the part and the
// largest size allowed. null when it is larger.
const [messageId, part, max] = arguments;
return (async () => {
  if (location.origin !== 'https://mail.google.com') throw Error('Expected Gmail.');
  const url = new URL(location.pathname, location.origin);
  url.search = new URLSearchParams({view:'att', th:messageId, attid:part, disp:'safe'});
  const res = await fetch(url, {mode:'same-origin', redirect:'error'});
  const type = res.headers.get('content-type') || 'application/octet-stream';
  if (!res.ok || type.includes('text/html')) throw Error('Gmail did not return the attachment.');
  if (Number(res.headers.get('content-length')) > max) return null;
  const reader = res.body.getReader();
  const chunks = [];
  let size = 0;
  while (true) {
    const {done, value} = await reader.read();
    if (done) break;
    size += value.length;
    if (size > max) { await reader.cancel(); return null; }
    chunks.push(value);
  }
  const data = await new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(r.result.split(',')[1]);
    r.onerror = reject;
    r.readAsDataURL(new Blob(chunks));
  });
  return {data, type};
})();
