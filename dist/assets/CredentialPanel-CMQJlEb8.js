import{M as e,N as t,a as n,c as r,d as i,f as a,i as o,j as s,l as c,m as l,o as u,p as d,s as f,u as p}from"./index-DEDkymaE.js";var m=[{value:`api_key`,label:`API Key`,hint:`A plain API key passed as a header or query param`,placeholder:`sk-… or your API key`},{value:`bearer`,label:`Bearer Token`,hint:`Will be sent as Authorization: Bearer <value>`,placeholder:`eyJ… or your token`},{value:`basic`,label:`Basic Auth`,hint:`Enter as username:password`,placeholder:`username:password`},{value:`oauth`,label:`OAuth Token`,hint:`An OAuth access or refresh token`,placeholder:`ya29.… or your OAuth token`},{value:`other`,label:`Other / Custom`,hint:`Any custom secret value`,placeholder:`Your secret value`}],h=6e4,g=`••• (unchanged)`,_=class{el;creds=[];usage={};usageKnown=!0;listError=null;editing=null;busy=!1;keyBannerTimer=null;clipboardTimer=null;ollamaCtl=null;constructor(){this.el=document.getElementById(`cred-panel`),this.el||(this.el=document.createElement(`div`),this.el.id=`cred-panel`,this.el.className=`cred-panel hidden`,document.body.appendChild(this.el))}async show(){this.editing=null,this.el.classList.remove(`hidden`),await this.refresh()}hide(){this.clearKeyBanner(),this.disposeOllama(),this.el.classList.add(`hidden`)}disposeOllama(){this.ollamaCtl?.dispose(),this.ollamaCtl=null}async refresh(){let[e,t]=await Promise.allSettled([d(),a()]);e.status===`fulfilled`?(this.creds=e.value,this.listError=null):this.listError=String(e.reason),this.usageKnown=t.status===`fulfilled`,this.usage=t.status===`fulfilled`?t.value:{},this.render()}async backupEncryptionKey(){if(this.busy)return;this.busy=!0;let e=this.el.querySelector(`#cred-key-backup`);e.disabled=!0;let t=e.textContent;e.textContent=`Loading…`;try{let e=await c();this.renderKeyBanner(e)}catch(e){String(e)!==`CANCELLED`&&await s(`Could not read the encryption key: ${e}`)}finally{e.disabled=!1,e.textContent=t,this.busy=!1}}clearKeyBanner(){this.keyBannerTimer&&clearTimeout(this.keyBannerTimer),this.keyBannerTimer=null;let e=this.el.querySelector(`#cred-key-banner-slot`);e&&(e.innerHTML=``)}scheduleClipboardClear(e){this.clipboardTimer&&clearTimeout(this.clipboardTimer),this.clipboardTimer=setTimeout(()=>{this.clipboardTimer=null,y(e)},h)}renderKeyBanner(t){let n=this.el.querySelector(`#cred-key-banner-slot`);if(!n)return;n.innerHTML=`
      <div class="esp-run-secret-banner">
        <div class="esp-run-secret-title">⚠ Your encryption key — save it now</div>
        <div class="esp-run-secret-desc">
          If the OS keychain entry holding this is ever lost, this is the <strong>only</strong> way
          to recover every credential saved above. To restore: stop the app, place this exact value
          in the key file the app expects (see <code>docs/credentials.md</code>), then restart —
          it's picked up automatically. This panel hides the key after 60 seconds.
        </div>
        <div class="esp-run-secret-row">
          <code class="esp-run-secret-value"></code>
          <button class="esp-run-secret-copy" type="button">Copy</button>
        </div>
      </div>`,n.querySelector(`.esp-run-secret-value`).textContent=t;let r=n.querySelector(`.esp-run-secret-copy`);r.addEventListener(`click`,()=>{e(r,t),this.scheduleClipboardClear(t)}),this.keyBannerTimer&&clearTimeout(this.keyBannerTimer),this.keyBannerTimer=setTimeout(()=>this.clearKeyBanner(),h)}render(){this.disposeOllama();let e=this.creds.length===0;this.el.innerHTML=`
      <div class="cred-panel-backdrop"></div>
      <div class="cred-panel-box">
        <div class="cred-panel-header">
          <div>
            <div class="cred-panel-title">Credentials</div>
            <div class="cred-panel-subtitle">API keys and service credentials — stored encrypted on your device. Never sent anywhere.</div>
          </div>
          <button class="cred-panel-close" id="cred-close" aria-label="Close">
            <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round">
              <line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/>
            </svg>
          </button>
        </div>

        <div class="cred-panel-body" id="cred-panel-body">
          <div class="cred-key-backup-row">
            <button class="cred-key-backup-btn" id="cred-key-backup" type="button">Backup Encryption Key</button>
            <span class="cred-key-backup-hint">Recover access if the OS keychain entry is ever lost — read this before you need it.</span>
          </div>
          <div id="cred-key-banner-slot"></div>
          ${this.listError===null?e?`
          <div class="cred-empty-state">
            <svg width="32" height="32" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" opacity="0.4"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>
            <div class="cred-empty-state-title">No credentials yet</div>
            <div class="cred-empty-state-desc">Add your first API key or service credential below. Credentials are used by nodes like HTTP Request, AI Prompt, and Send Email.</div>
          </div>`:`
          <div class="cred-list" id="cred-list">
            ${this.renderList()}
          </div>`:`
          <div class="cred-empty-state" role="alert">
            <div class="cred-empty-state-title">Could not load credentials</div>
            <div class="cred-empty-state-desc"></div>
            <button type="button" class="code-load-btn" id="cred-retry">Try again</button>
          </div>`}

          <div class="cred-add-section${this.editing?` is-editing`:``}">
            <div class="cred-add-header">
              <div class="cred-add-title">${this.formTitle()}</div>
            </div>
            <div class="cred-form" id="cred-form">
              ${this.renderForm()}
            </div>
          </div>
        </div>

        <div class="cred-panel-footer">
          <div class="cred-save-error hidden" id="cred-save-error"></div>
          <div class="cred-footer-actions">
            ${this.editing?`<button type="button" class="cred-cancel-btn" id="cred-cancel">Cancel</button>`:``}
            <button class="btn-primary cred-save-btn" id="cred-save">${this.editing?`Save Changes`:`Save Credential`}</button>
          </div>
        </div>
      </div>`,this.el.querySelector(`#cred-close`).addEventListener(`click`,()=>this.hide()),this.el.querySelector(`.cred-panel-backdrop`).addEventListener(`click`,()=>this.hide()),this.el.querySelector(`#cred-key-backup`).addEventListener(`click`,()=>this.backupEncryptionKey());let t=this.el.querySelector(`#cred-retry`);t&&(this.el.querySelector(`.cred-empty-state-desc`).textContent=this.listError,t.addEventListener(`click`,()=>void this.refresh())),this.bindForm(),this.bindList()}formTitle(){return this.editing?`Editing — ${t(this.editing.name)}`:this.creds.length===0?`Add your first credential`:`Add a credential`}renderList(){return this.creds.length?this.creds.map(e=>{let n=this.usage[e.id]??[],r=this.usageKnown?n.length?`Used by ${n.length} workflow${n.length===1?``:`s`}`:`Not used by any workflow`:`Usage unknown`,i=n.length?n.join(`, `):r;return`
      <div class="cred-item${this.editing?.id===e.id?` editing`:``}" data-id="${t(e.id)}">
        <div class="cred-item-icon"><svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="7.5" cy="15.5" r="3.5"/><path d="M21 2l-9.6 9.6"/><path d="M15.5 7.5l3 3L22 7l-3-3"/></svg></div>
        <div class="cred-item-info">
          <div class="cred-item-name" title="${t(e.name)}">${t(e.name)}</div>
          <div class="cred-item-id" title="${t(e.id)}">${t(e.id)}</div>
          <div class="cred-item-usage${n.length||!this.usageKnown?``:` unused`}" title="${t(i)}" data-tooltip="${t(i)}">${t(r)}</div>
        </div>
        <span class="cred-item-type">${t(b(e.cred_type))}</span>
        <div class="cred-item-actions">
          <button class="cred-item-edit" data-id="${t(e.id)}" title="View / edit this credential">Edit</button>
          <button class="cred-item-del" data-id="${t(e.id)}" title="Delete this credential">Delete</button>
        </div>
      </div>`}).join(``):`<div class="cred-empty">
        No credentials saved yet. Add your first API key below.
      </div>`}renderForm(){let e=this.editing,n=m.find(t=>t.value===e?.cred_type)??m[0];return`
      <div class="field-group">
        <label class="field-label">Type</label>
        <div id="cred-type-wrap"></div>
        <div class="field-hint" id="cred-type-hint">${t(n.hint)}</div>
      </div>
      <div class="field-group">
        <label class="field-label">Name</label>
        <input id="cred-name" type="text" placeholder="e.g. OpenAI Production Key" autocomplete="off" value="${t(e?.name??``)}" />
        <div class="field-hint">A label to identify this credential in the UI</div>
      </div>
      <div class="field-group">
        <label class="field-label">ID / Key</label>
        <input id="cred-id" type="text" placeholder="e.g. openai_prod (no spaces)" autocomplete="off" value="${t(e?.id??``)}" ${e?`readonly`:``} />
        <div class="field-hint">${e?`ID can't be changed after creation — delete and re-add to use a different one`:`Short identifier used in nodes — auto-filled from name`}</div>
      </div>
      <div class="field-group">
        <label class="field-label">Secret Value</label>
        <div class="cred-secret-wrap">
          <input id="cred-value" type="password" placeholder="${t(e?g:n.placeholder)}" autocomplete="new-password" value="" />
          <button type="button" class="cred-show-btn" id="cred-show" title="Show / hide" data-tooltip="Show / hide" aria-label="Show or hide secret value">
            <svg id="cred-eye-icon" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round">
              <path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"/><circle cx="12" cy="12" r="3"/>
            </svg>
          </button>
        </div>
        <div class="field-hint">${e?`Leave blank to keep the saved secret. Saved secrets are never shown.`:`Stored encrypted on your device. Never sent to Aerini servers.`}</div>
      </div>
      <details class="cred-advanced"${e&&(e.provider||e.model||e.base_url)?` open`:``}>
        <summary class="cred-advanced-summary">Advanced (optional) — provider, model, base URL</summary>
        <div class="field-group">
          <label class="field-label">Provider</label>
          <div class="field-multiline-wrap">
            <input id="cred-meta-provider" type="text" placeholder="e.g. openai, anthropic, gemini" autocomplete="off" value="${t(e?.provider??``)}" />
            <div id="cred-provider-picker-slot"></div>
          </div>
          <div class="field-hint">Pick a known provider, or type any other value (a proxy or self-hosted alias) — the field always stays editable.</div>
        </div>
        <div class="field-group">
          <label class="field-label">Model</label>
          <div class="field-multiline-wrap">
            <input id="cred-meta-model" type="text" placeholder="e.g. gpt-5.6, claude-sonnet-5-5" autocomplete="off" value="${t(e?.model??``)}" />
            <button type="button" class="code-load-btn" id="cred-fetch-models">Fetch Models</button>
            <div id="cred-ollama-slot"></div>
            <div id="cred-model-list-slot"></div>
          </div>
        </div>
        <div class="field-group">
          <label class="field-label">Base URL</label>
          <div class="field-multiline-wrap">
            <input id="cred-meta-base-url" type="text" placeholder="Leave blank for provider default" autocomplete="off" value="${t(e?.base_url??``)}" />
            <div id="cred-base-url-help-slot"></div>
          </div>
        </div>
        <div class="field-hint">Not secret — used to auto-fill matching fields on AI nodes when this credential is selected.</div>
      </details>`}bindForm(){let e=this.el.querySelector(`#cred-save`),t=this.el.querySelector(`#cred-cancel`),r=this.el.querySelector(`#cred-save-error`),a=this.el.querySelector(`#cred-name`),s=this.el.querySelector(`#cred-id`),c=this.el.querySelector(`#cred-value`),d=this.el.querySelector(`#cred-type-hint`),p=this.el.querySelector(`#cred-type-wrap`),h=this.el.querySelector(`#cred-show`),_=this.el.querySelector(`#cred-eye-icon`),y=this.el.querySelector(`#cred-meta-provider`),b=this.el.querySelector(`#cred-meta-model`),x=this.el.querySelector(`#cred-meta-base-url`),C=this.el.querySelector(`#cred-fetch-models`),w=this.el.querySelector(`#cred-model-list-slot`),T=this.el.querySelector(`#cred-ollama-slot`),E=``,D=()=>{let e=JSON.stringify(B());e!==E&&(E=e,this.ollamaCtl?.refresh())},O=this.el.querySelector(`#cred-provider-picker-slot`),k=this.editing?.cred_type??m[0].value;p.appendChild(S(m,e=>{d.textContent=e.hint,c.placeholder=this.editing?g:e.placeholder,k=e.value},k));let A=[`openai`,`anthropic`,`gemini`,`local`];function j(){O.innerHTML=``,O.appendChild(n(A,y.value.trim(),e=>{y.value=e,j(),P(),D()}))}j();let M=`http://localhost:11434/v1`,N=this.el.querySelector(`#cred-base-url-help-slot`);function P(){let e=y.value.trim()===`local`;if(x.placeholder=e?`e.g. ${M} (Ollama)`:`Leave blank for provider default`,N.innerHTML=``,!e)return;let t=document.createElement(`button`);t.type=`button`,t.className=`code-load-btn`,t.textContent=`Use Ollama defaults`,t.addEventListener(`click`,()=>{x.value=M,D()}),N.appendChild(t)}P();let F=()=>{(!x.value.trim()||v(x.value))&&D()};y.addEventListener(`input`,()=>{j(),P(),F()}),x.addEventListener(`input`,F),c.addEventListener(`input`,F);for(let e of[y,x,c])e.addEventListener(`change`,D);let I=!!this.editing;s.addEventListener(`input`,()=>{I=!0}),a.addEventListener(`input`,()=>{I||(s.value=a.value.trim().toLowerCase().replace(/[^a-z0-9]+/g,`_`).replace(/^_+|_+$/g,``).slice(0,40))}),h.addEventListener(`click`,()=>{let e=c.type===`text`;c.type=e?`password`:`text`,_.innerHTML=e?`<path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"/><circle cx="12" cy="12" r="3"/>`:`<path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94"/><path d="M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19"/><line x1="1" y1="1" x2="23" y2="23"/>`});let L=`Fetch Models`,R=0,z=async(e=!1)=>{let t=++R;C.disabled=!0,C.textContent=`Fetching…`;try{let r=y.value.trim()||`auto`,a=x.value.trim(),o=this.editing?.id,s=o&&!c.value?await i(o,r,a):await f(r,a,c.value);if(t!==R)return;if(!s.length&&e){w.innerHTML=``;let e=document.createElement(`div`);e.className=`config-hint`,e.textContent=`No models are installed on this server.`,w.appendChild(e),C.textContent=L;return}if(!s.length)throw Error(`no models returned`);w.innerHTML=``;let l=document.createElement(`div`);l.className=`config-hint`,l.textContent=`${s.length} model${s.length===1?``:`s`} found — select one, or keep typing above.`,w.appendChild(l),w.appendChild(n(s,b.value,e=>{b.value=e})),C.textContent=L}catch(e){if(t!==R)return;C.textContent=`Couldn't fetch — try again`,w.innerHTML=``;let n=document.createElement(`div`);n.className=`config-hint config-hint-warn`,n.textContent=u(e),w.appendChild(n),setTimeout(()=>{C.textContent=L},2500)}finally{t===R&&(C.disabled=!1)}};C.addEventListener(`click`,()=>{z()});let B=()=>{let e=y.value.trim()||`auto`,t=x.value.trim();if(e!==`local`&&e!==`auto`||!t)return null;if(c.value)return{provider:e,base_url:t,api_key:c.value};let n=this.editing?.id;return n?{provider:e,base_url:t,credential_id:n}:{provider:e,base_url:t}};E=JSON.stringify(B()),this.ollamaCtl=o({getTarget:B,getModel:()=>b.value,onModelsChanged:()=>{z(!0)}}),T.appendChild(this.ollamaCtl.el),t?.addEventListener(`click`,()=>this.cancelEdit()),e.addEventListener(`click`,async()=>{let t=a.value.trim(),n=s.value.trim().replace(/\s+/g,`_`),i=c.value;if(r.classList.add(`hidden`),!t){this.showFormError(`Name is required`);return}if(!n){this.showFormError(`ID is required`);return}let o=this.editing!==null;if(!i&&!o&&y.value.trim()!==`local`)this.showFormError(`Secret value is required`);else if(!/^[a-zA-Z0-9_-]+$/.test(n))this.showFormError(`ID can only contain letters, numbers, underscores, and hyphens`);else{e.disabled=!0,e.textContent=`Saving…`;try{let e=y.value.trim(),r=b.value.trim(),a=x.value.trim();await l({id:n,name:t,value:i,cred_type:k,provider:e||void 0,model:r||void 0,base_url:a||void 0},o),this.editing=null,await this.refresh()}catch(t){this.showFormError(`Save failed: ${t}`),e.disabled=!1,e.textContent=this.editing?`Save Changes`:`Save Credential`}}})}showFormError(e){let t=this.el.querySelector(`#cred-save-error`);t.textContent=e,t.classList.remove(`hidden`)}bindList(){this.el.querySelectorAll(`.cred-item-edit`).forEach(e=>{e.addEventListener(`click`,()=>this.startEdit(e.dataset.id,e))}),this.el.querySelectorAll(`.cred-item-del`).forEach(e=>{e.addEventListener(`click`,async()=>{if(!this.busy){this.busy=!0;try{let t=e.dataset.id,n=this.creds.find(e=>e.id===t);if(!await s(`Delete credential "${n?.name??t}"? Nodes using it will stop working.`,!0,`Delete`))return;e.disabled=!0,e.textContent=`Deleting…`;try{await r(t),this.editing?.id===t&&(this.editing=null),await this.refresh()}catch(t){e.disabled=!1,e.textContent=`Delete`,await s(`Delete failed: ${t}`)}}finally{this.busy=!1}}})})}async startEdit(e,t){if(this.busy)return;let n=this.creds.find(t=>t.id===e);if(!n)return;this.busy=!0,t.disabled=!0;let r=t.textContent;t.textContent=`Loading…`;try{let t;try{t=await p(e)}catch(e){await s(`Could not read this credential's saved provider, model and Base URL, so it can't be edited right now: ${e}`);return}this.editing={id:n.id,name:n.name,cred_type:n.cred_type,provider:t?.provider??``,model:t?.model??``,base_url:t?.base_url??``},this.render()}finally{t.disabled=!1,t.textContent=r,this.busy=!1}}cancelEdit(){this.editing=null,this.render()}};function v(e){try{let t=new URL(e.trim()).hostname;return t===`localhost`||t===`[::1]`||/^127(\.\d{1,3}){3}$/.test(t)}catch{return!1}}async function y(e){try{let t=!0;try{t=await navigator.clipboard.readText()===e}catch{t=!0}t&&await navigator.clipboard.writeText(``)}catch{return}}function b(e){return{api_key:`API Key`,bearer:`Bearer`,basic:`Basic Auth`,oauth:`OAuth`,other:`Custom`}[e]??e}var x=null;function S(e,t,n){x?.(),x=null;let r=e.find(e=>e.value===n)??e[0],i=document.createElement(`div`);i.className=`csel-wrap`;let a=document.createElement(`button`);a.type=`button`,a.className=`csel-trigger`;let o=document.createElement(`span`);o.className=`csel-label`,o.textContent=r.label,o.title=r.label;let s=document.createElement(`span`);s.className=`csel-arrow`,s.innerHTML=`<svg width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><polyline points="6 9 12 15 18 9"/></svg>`,a.appendChild(o),a.appendChild(s),i.appendChild(a);let c=document.createElement(`div`);c.className=`csel-dropdown hidden`,e.forEach(e=>{let n=document.createElement(`button`);n.type=`button`,n.className=`csel-option`+(e.value===r.value?` selected`:``),n.textContent=e.label,n.addEventListener(`mousedown`,i=>{i.preventDefault(),r=e,o.textContent=e.label,o.title=e.label,c.querySelectorAll(`.csel-option`).forEach(e=>e.classList.remove(`selected`)),n.classList.add(`selected`),c.classList.add(`hidden`),a.setAttribute(`aria-expanded`,`false`),t(e)}),c.appendChild(n)}),i.appendChild(c),a.addEventListener(`click`,()=>{let e=!c.classList.contains(`hidden`);c.classList.toggle(`hidden`,e),a.setAttribute(`aria-expanded`,String(!e))});let l=e=>{i.contains(e.target)||(c.classList.add(`hidden`),a.setAttribute(`aria-expanded`,`false`))};return document.addEventListener(`mousedown`,l),x=()=>document.removeEventListener(`mousedown`,l),i}export{_ as CredentialPanel};