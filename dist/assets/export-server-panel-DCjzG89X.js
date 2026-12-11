import{s as e}from"./vendor-DkgPAToy.js";import{A as t,j as n}from"./index-Ccz8bXG8.js";var r=`<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>`;function i(t,n){let i=document.getElementById(`export-server-panel-overlay`);if(i?.querySelector(`[aria-busy="true"]`))return;i&&i.remove();let s=document.getElementById(`output-drawer`);s&&!s.classList.contains(`hidden`)&&s.classList.add(`hidden`);let c=document.createElement(`div`);c.id=`export-server-panel-overlay`,c.className=`panel-overlay`;let l=document.createElement(`div`);l.className=`panel-drawer export-server-panel`,l.setAttribute(`role`,`dialog`),l.setAttribute(`aria-modal`,`true`),l.setAttribute(`aria-label`,`Export for Server`),c.appendChild(l),document.body.appendChild(c);let u=()=>{l.getAttribute(`aria-busy`)!==`true`&&(document.removeEventListener(`keydown`,d,!0),c.remove())},d=e=>{e.key===`Escape`&&u()};document.addEventListener(`keydown`,d,!0),c.addEventListener(`click`,e=>{e.target===c&&u()}),t?(l.innerHTML=`
    <div class="panel-header">
      <h2 class="panel-title">Export for Server</h2>
      <button class="panel-close-btn" aria-label="Close">${r}</button>
    </div>
    <div class="panel-body esp-body">
      <div id="esp-loading" class="esp-loading">Checking workflow…</div>
      <div id="esp-content" hidden></div>
    </div>`,l.querySelector(`.panel-close-btn`)?.addEventListener(`click`,u),Promise.all([e(`validate_workflow_for_export`,{workflowId:t}),e(`list_credentials`).catch(()=>null)]).then(([e,r])=>{let i=r?new Set(r.map(e=>e.id)):null;o(l,t,e,i,n)}).catch(e=>a(l,String(e)))):(l.innerHTML=`
      <div class="panel-header">
        <h2 class="panel-title">Export for Server</h2>
        <button class="panel-close-btn" aria-label="Close">${r}</button>
      </div>
      <div class="panel-body esp-body">
        <div class="esp-callout-warn">
          No workflow is open. Open a workflow on the canvas first, then export it.
        </div>
      </div>`,l.querySelector(`.panel-close-btn`)?.addEventListener(`click`,u))}function a(e,t){let r=e.querySelector(`#esp-loading`),i=e.querySelector(`#esp-content`);r&&(r.hidden=!0),i&&(i.hidden=!1,i.innerHTML=`<div class="esp-callout-error">${n(t)}</div>`)}function o(t,r,i,a,o){let l=t.querySelector(`#esp-loading`),u=t.querySelector(`#esp-content`);if(l&&(l.hidden=!0),!u)return;u.hidden=!1;let d=a!==null&&i.credentials.some(e=>!a.has(e.credential_id)),f=a===null?`<p class="esp-cred-warning">⚠ Could not read the stored credentials, so their status is unknown. Check them in the Credentials panel before deploying.</p>`:d?`<p class="esp-cred-warning">⚠ Fill the credentials marked below before deploying.</p>`:``,p=i.credentials.length===0?`<p class="esp-note">This workflow uses no credentials.</p>`:`${f}
      <table class="esp-cred-table">
        <thead><tr><th>Status</th><th>Credential</th><th>Environment variable</th><th>Used by</th></tr></thead>
        <tbody>
          ${i.credentials.map(e=>{let t=a===null,r=a?.has(e.credential_id)??!1;return`<tr class="${t||r?``:`esp-cred-row--empty`}">
              <td class="esp-cred-status">${t?`<span class="esp-muted" title="Status unknown" data-tooltip="Status unknown">?</span>`:r?`<span class="esp-cred-ok"  title="Credential is filled" data-tooltip="Credential is filled">✓</span>`:`<span class="esp-cred-warn" title="Credential is empty" data-tooltip="Credential is empty">⚠</span>`}</td>
              <td>${n(e.credential_id)}</td>
              <td><code>${n(e.env_var_name)}</code></td>
              <td class="esp-muted">${n(e.node_name)}</td>
            </tr>`}).join(``)}
        </tbody>
      </table>
      <p class="esp-note">
        You will set these as environment variables on your server.
        They are never stored in the package — only their names are listed.
      </p>`,m=i.variables.length===0?``:`
    <table class="esp-cred-table">
      <thead><tr><th>Variable</th><th>Suggested env key</th></tr></thead>
      <tbody>
        ${i.variables.map(e=>`
          <tr>
            <td><code>$vars.${n(e)}</code></td>
            <td><code>AERINI_VAR_${n(e.toUpperCase())}</code></td>
          </tr>
        `).join(``)}
      </tbody>
    </table>
    <p class="esp-note">
      These are referenced via <code>{{$vars.x}}</code> in your workflow.
      Set them as environment variables on your server.
    </p>`;u.innerHTML=`
    <p class="esp-intro">
      Generates a self-contained deployment package for your workflow.
      Choose your target environment below.
    </p>

    <div class="esp-field-row">
      <div class="esp-field">
        <span class="esp-field-label">Trigger</span>
        <span class="esp-field-value">${n(i.trigger_desc)}</span>
      </div>
    </div>

    ${i.variables.length>0?`
    <h3 class="esp-section-title">Required variables</h3>
    ${m}`:``}

    <div class="esp-tab-bar" role="tablist" aria-label="Deployment target">
      <button id="esp-tab-linux" class="esp-tab esp-tab--active" role="tab"
              aria-selected="true"  aria-controls="esp-pane-linux">
        🖥 Linux Server
      </button>
      <button id="esp-tab-docker" class="esp-tab" role="tab"
              aria-selected="false" aria-controls="esp-pane-docker">
        🐳 Docker
      </button>
    </div>

    <div id="esp-pane-linux" role="tabpanel" aria-labelledby="esp-tab-linux">
      <p class="esp-note esp-pane-desc">
        Generates a zip with a self-installing systemd service.
        Unzip it on any Linux server and run <code>./install.sh</code>.
        No Rust required on the server.
      </p>

      <h3 class="esp-section-title">Credentials</h3>
      ${p}

      <h3 class="esp-section-title">Status page port</h3>
      <p class="esp-note">
        The server will serve a live status page on this port.
        Make sure it's open in your server's firewall.
      </p>
      <div class="esp-port-action-row">
        <input id="esp-port-linux" class="esp-input esp-port-input" type="number"
               min="1024" max="65535" value="7700" />
        <div class="esp-generate-wrap">
          <button id="esp-generate-linux-btn" class="esp-primary-btn">
            ⬇ Generate Linux Package
          </button>
          <span id="esp-generating-linux" hidden class="esp-generating-label">
            <span class="esp-spinner"></span>Building package…
          </span>
        </div>
      </div>

      <div id="esp-success-linux" hidden class="esp-success-block">
        <div class="esp-callout esp-mt">
          <strong>Package saved.</strong><br>
          Upload it to your server and run:<br>
          <code>unzip aerini-server-*.zip &amp;&amp; chmod +x install.sh &amp;&amp; ./install.sh</code><br>
          A fresh server may not have <code>unzip</code>: <code>sudo apt install unzip</code>
        </div>
      </div>
    </div>

    <div id="esp-pane-docker" role="tabpanel" aria-labelledby="esp-tab-docker" hidden>
      <p class="esp-note esp-pane-desc">
        Generates a zip with a <code>docker-compose.yml</code> that runs the official Aerini
        image for single-workflow serve mode, plus a build-from-source option for ARM servers
        and forks. A workflow that starts on a Webhook also gets a Caddy container for HTTPS; you will need a domain name. Run <code>docker compose up -d</code> — no Rust required on the host.
      </p>

      <h3 class="esp-section-title">Credentials</h3>
      ${p}

      <h3 class="esp-section-title">Status page port (host)</h3>
      <p class="esp-note">
        The status page will be mapped to this port on the host machine.
        The container always runs on port 7700 internally.
      </p>
      <div class="esp-port-action-row">
        <input id="esp-port-docker" class="esp-input esp-port-input" type="number"
               min="1024" max="65535" value="7700" />
        <div class="esp-generate-wrap">
          <button id="esp-generate-docker-btn" class="esp-primary-btn">
            ⬇ Generate Docker Package
          </button>
          <span id="esp-generating-docker" hidden class="esp-generating-label">
            <span class="esp-spinner"></span>Building package…
          </span>
        </div>
      </div>

      <div id="esp-success-docker" hidden class="esp-success-block">
        <div class="esp-callout esp-mt">
          <strong>Package saved.</strong><br>
          Extract the zip, fill in <code>.env</code>, then run:<br>
          <code>docker compose up -d</code>
        </div>
      </div>
    </div>`;let h=u.querySelector(`#esp-tab-linux`),g=u.querySelector(`#esp-tab-docker`),_=u.querySelector(`#esp-pane-linux`),v=u.querySelector(`#esp-pane-docker`),y=e=>{let t=e===`linux`;h?.classList.toggle(`esp-tab--active`,t),g?.classList.toggle(`esp-tab--active`,!t),h?.setAttribute(`aria-selected`,String(t)),g?.setAttribute(`aria-selected`,String(!t)),_&&(_.hidden=!t),v&&(v.hidden=t)};h?.addEventListener(`click`,()=>y(`linux`)),g?.addEventListener(`click`,()=>y(`docker`));let b=t.querySelector(`.panel-close-btn`),x=u.querySelector(`#esp-generate-linux-btn`),S=u.querySelector(`#esp-generating-linux`),C=u.querySelector(`#esp-success-linux`),w=u.querySelector(`#esp-port-linux`),T=u.querySelector(`#esp-generate-docker-btn`),E=u.querySelector(`#esp-generating-docker`),D=u.querySelector(`#esp-success-docker`),O=u.querySelector(`#esp-port-docker`),k=(e,n)=>{t.setAttribute(`aria-busy`,String(e)),b&&(b.disabled=e),x&&(x.disabled=e),T&&(T.disabled=e),n&&(n.hidden=!e)};x?.addEventListener(`click`,async()=>{let t=parseInt(w?.value??`7700`,10);if(isNaN(t)||t<1024||t>65535)o(`Port must be between 1024 and 65535`,`error`);else{k(!0,S);try{let n=await e(`generate_server_package`,{request:{workflow_id:r,status_port:t}}),i=`aerini-server-${n.workflow_name.replace(/[^a-z0-9-]/gi,`_`)}.zip`,a=await e(`save_export_zip`,{zipPath:n.zip_path,filename:i}).catch(e=>{if(e!==`cancelled`)throw Error(e);return null});a&&C&&(C.hidden=!1),a&&(o(`Linux server package saved`,`success`),c(u,n.run_secret_plaintext,s(a)))}catch(e){o(`Export failed: ${String(e)}`,`error`)}finally{k(!1,S)}}}),T?.addEventListener(`click`,async()=>{let t=parseInt(O?.value??`7700`,10);if(isNaN(t)||t<1024||t>65535)o(`Port must be between 1024 and 65535`,`error`);else{k(!0,E);try{let n=await e(`generate_docker_package`,{request:{workflow_id:r,status_port:t}}),i=`aerini-docker-${n.workflow_name.replace(/[^a-z0-9-]/gi,`_`)}.zip`,a=await e(`save_export_zip`,{zipPath:n.zip_path,filename:i}).catch(e=>{if(e!==`cancelled`)throw Error(e);return null});a&&D&&(D.hidden=!1),a&&(o(`Docker package saved`,`success`),c(u,n.run_secret_plaintext,s(a)))}catch(e){o(`Export failed: ${String(e)}`,`error`)}finally{k(!1,E)}}})}function s(e){return e.split(/[\\/]/).pop()||e}function c(e,r,i){if(!e)return;let a=document.createElement(`div`);a.className=`esp-run-secret-banner`,a.innerHTML=`
    <div class="esp-run-secret-title">⚠ Save the run secret for ${n(i)} — shown once</div>
    <div class="esp-run-secret-desc">
      This secret authenticates <code>POST /api/run</code> and <code>GET /api/logs</code>.
      It is <strong>not stored in the zip</strong> — only its hash is. Copy it now.
    </div>
    <div class="esp-run-secret-row">
      <code class="esp-run-secret-value">${n(r)}</code>
      <button class="esp-run-secret-copy" type="button">Copy</button>
    </div>`;let o=a.querySelector(`.esp-run-secret-copy`);o.addEventListener(`click`,()=>{t(o,r)}),e.appendChild(a),a.scrollIntoView?.({block:`nearest`})}export{i as showExportServerPanel};