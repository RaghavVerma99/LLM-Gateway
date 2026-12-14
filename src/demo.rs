use axum::response::Html;

pub async fn demo_page() -> Html<&'static str> {
    Html(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>LLM Gateway Demo</title>
  <style>
    body { font-family: system-ui, sans-serif; max-width: 900px; margin: 2rem auto; padding: 0 1rem; line-height: 1.4; }
    .row { display: flex; gap: 1rem; flex-wrap: wrap; }
    .card { border: 1px solid #ddd; border-radius: 8px; padding: 1rem; margin: 1rem 0; flex: 1; min-width: 280px; }
    label { display:block; margin-top: .5rem; font-size: .9rem; }
    input, select, textarea, button { width: 100%; padding: .5rem; margin-top: .25rem; box-sizing: border-box; }
    button { cursor: pointer; }
    pre { background: #f6f6f6; padding: .75rem; overflow: auto; border-radius: 6px; }
    .muted { color: #555; font-size: .9rem; }
  </style>
</head>
<body>
  <h1>LLM Gateway Demo</h1>
  <p class="muted">Point this page at a running gateway and fake provider admin endpoint. Use the failure controls, then send a request.</p>

  <div class="row">
    <div class="card">
      <h3>Config</h3>
      <label>Gateway URL <input id="gateway" value="" /></label>
      <label>Fake provider admin URL <input id="fake" value="http://127.0.0.1:9999" /></label>
      <label>Gateway API key (optional) <input id="key" placeholder="sk-gw-..." /></label>
      <label>Fake admin token (optional) <input id="fakeToken" placeholder="x-admin-token" /></label>
      <label>Model <input id="model" value="fake-model" /></label>
    </div>
    <div class="card">
      <h3>Failure mode (fake provider)</h3>
      <label>Mode
        <select id="mode">
          <option value="ok">ok</option>
          <option value="error">error</option>
          <option value="midstream">midstream</option>
        </select>
      </label>
      <button onclick="setMode()">Set failure mode</button>
      <button onclick="resetMode()">Reset to ok</button>
      <pre id="adminOut"></pre>
    </div>
  </div>

  <div class="card">
    <h3>Send request</h3>
    <label>Prompt <textarea id="prompt" rows="3">Hello from the demo</textarea></label>
    <label><input type="checkbox" id="stream" style="width:auto" /> Stream</label>
    <button onclick="sendReq()">Send chat completion</button>
    <pre id="out"></pre>
  </div>

<script>
function fakeHeaders() {
  const h = {'content-type':'application/json'};
  const t = document.getElementById('fakeToken').value.trim();
  if (t) h['x-admin-token'] = t;
  return h;
}
async function setMode() {
  const fake = document.getElementById('fake').value.replace(/\/$/, '');
  const mode = document.getElementById('mode').value;
  const r = await fetch(fake + '/__admin/failure', {method:'POST', headers: fakeHeaders(), body: JSON.stringify({mode})});
  document.getElementById('adminOut').textContent = await r.text();
}
async function resetMode() {
  const fake = document.getElementById('fake').value.replace(/\/$/, '');
  const h = fakeHeaders(); delete h['content-type'];
  const r = await fetch(fake + '/__admin/reset', {method:'POST', headers: h});
  document.getElementById('adminOut').textContent = await r.text();
}
document.getElementById('gateway').value = window.location.origin;
async function sendReq() {
  const gw = document.getElementById('gateway').value.replace(/\/$/, '');
  const key = document.getElementById('key').value.trim();
  const model = document.getElementById('model').value;
  const prompt = document.getElementById('prompt').value;
  const stream = document.getElementById('stream').checked;
  const headers = {'content-type':'application/json'};
  if (key) headers['authorization'] = 'Bearer ' + key;
  const body = {model, messages:[{role:'user', content: prompt}], stream};
  const out = document.getElementById('out');
  out.textContent = '...';
  try {
    const r = await fetch(gw + '/v1/chat/completions', {method:'POST', headers, body: JSON.stringify(body)});
    if (stream) {
      const text = await r.text();
      out.textContent = 'status=' + r.status + '\n\n' + text;
    } else {
      const text = await r.text();
      out.textContent = 'status=' + r.status + '\n\n' + text;
    }
  } catch (e) {
    out.textContent = String(e);
  }
}
</script>
</body>
</html>"#,
    )
}
