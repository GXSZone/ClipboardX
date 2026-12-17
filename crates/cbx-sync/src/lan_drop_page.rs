//! Self-contained bilingual HTML/CSS/JS portal page served by [`crate::lan_drop::LanDropServer`]
//! during an active on-demand LAN Quick Drop session.
//!
//! Security and runtime invariants:
//! - Zero external assets, fonts, stylesheets, or CDN scripts (100% offline-capable).
//! - Session base path and server size/dimension limits are injected via script-safe JSON encoding.
//! - Uploads flow through a strict single-flight FIFO queue so multi-image drops, rapid Ctrl/Cmd+V
//!   pastes, and back-to-back text sends never saturate `MAX_LAN_DROP_CONCURRENT_CONNS`.
//! - All user-supplied text, filenames, and server replies render via `textContent` (zero HTML injection).

const PORTAL_HTML_TEMPLATE: &str = r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1">
<title>ClipboardX Quick Drop</title>
<style>
:root{
  color-scheme:dark light;
  --bg:#0f1219;
  --surface:#171c26;
  --surface-2:#10141d;
  --surface-hover:#1f2634;
  --border:rgba(148,163,184,.18);
  --fg:#eef2f9;
  --fg-sub:#9aa5b8;
  --accent:#3b82f6;
  --accent-soft:rgba(59,130,246,.16);
  --accent-fg:#93c5fd;
  --ok:#22c55e;
  --ok-soft:rgba(34,197,94,.16);
  --ok-fg:#86efac;
  --err:#ef4444;
  --err-soft:rgba(239,68,68,.16);
  --err-fg:#fca5a5;
  --warn-soft:rgba(245,158,11,.16);
  --warn-fg:#fcd34d;
  --shadow:0 10px 28px rgba(0,0,0,.28);
}
@media (prefers-color-scheme:light){
  :root{
    --bg:#f3f6fb;
    --surface:#ffffff;
    --surface-2:#f4f7fc;
    --surface-hover:#e9eff8;
    --border:rgba(15,23,42,.10);
    --fg:#0f172a;
    --fg-sub:#475569;
    --accent:#2563eb;
    --accent-soft:#e8f1ff;
    --accent-fg:#1d4ed8;
    --ok:#16a34a;
    --ok-soft:#e6f7ed;
    --ok-fg:#15803d;
    --err:#dc2626;
    --err-soft:#feeceb;
    --err-fg:#b91c1c;
    --warn-soft:#fef3dc;
    --warn-fg:#b45309;
    --shadow:0 6px 20px rgba(15,23,42,.06);
  }
}
*{box-sizing:border-box;margin:0;padding:0}
body{
  font-family:-apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Microsoft YaHei",Roboto,sans-serif;
  background:var(--bg);
  color:var(--fg);
  padding:18px 16px 32px;
  max-width:600px;
  margin:0 auto;
  line-height:1.5;
  -webkit-font-smoothing:antialiased;
}
header{
  display:flex;
  align-items:center;
  justify-content:space-between;
  gap:12px;
  margin-bottom:16px;
}
.brand{display:flex;flex-direction:column;gap:4px;min-width:0}
h1{font-size:18px;font-weight:700;letter-spacing:-0.01em;line-height:1.25}
.session-meta{display:flex;align-items:center;gap:6px;font-size:12px;color:var(--fg-sub)}
.live-dot{width:7px;height:7px;border-radius:99px;background:var(--ok);flex-shrink:0}
.lang-switch{
  display:inline-flex;
  align-items:center;
  background:var(--surface);
  border:1px solid var(--border);
  border-radius:9px;
  padding:2px;
  gap:2px;
  flex-shrink:0;
}
.lang-btn{
  border:none;
  background:transparent;
  color:var(--fg-sub);
  font-size:12px;
  font-weight:600;
  padding:5px 10px;
  border-radius:7px;
  cursor:pointer;
  transition:background .15s,color .15s;
}
.lang-btn[aria-pressed="true"]{
  background:var(--accent-soft);
  color:var(--accent-fg);
}
.card{
  background:var(--surface);
  border:1px solid var(--border);
  border-radius:14px;
  padding:16px;
  margin-bottom:14px;
  box-shadow:var(--shadow);
}
.card-head{
  display:flex;
  align-items:center;
  justify-content:space-between;
  gap:8px;
  margin-bottom:10px;
}
.card h2{font-size:14px;font-weight:650;color:var(--fg)}
.card-hint{font-size:12px;color:var(--fg-sub)}
textarea{
  width:100%;
  min-height:104px;
  background:var(--surface-2);
  color:var(--fg);
  border:1px solid var(--border);
  border-radius:10px;
  padding:11px 12px;
  font-size:14px;
  line-height:1.5;
  resize:vertical;
  outline:none;
  margin-bottom:10px;
  font-family:inherit;
}
textarea:focus{border-color:var(--accent);box-shadow:0 0 0 3px var(--accent-soft)}
.action-row{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap}
.kbd-hint{font-size:12px;color:var(--fg-sub)}
button{
  display:inline-flex;
  align-items:center;
  justify-content:center;
  gap:6px;
  padding:10px 16px;
  border:none;
  border-radius:10px;
  background:var(--accent);
  color:#fff;
  font-size:14px;
  font-weight:600;
  cursor:pointer;
  transition:opacity .15s,transform .08s,background .15s;
}
button:hover{opacity:.92}
button:active{transform:scale(.98)}
button:disabled{opacity:.5;cursor:not-allowed}
.btn-full{width:100%}
.btn-secondary{background:var(--surface-2);color:var(--fg);border:1px solid var(--border)}
.btn-secondary:hover{background:var(--surface-hover);opacity:1}
.btn-ghost{
  background:transparent;
  color:var(--fg-sub);
  border:1px solid var(--border);
  padding:5px 10px;
  font-size:12px;
  border-radius:8px;
}
.btn-ghost:hover{background:var(--surface-hover);color:var(--fg);opacity:1}
.btn-mini{
  padding:4px 9px;
  font-size:12px;
  border-radius:7px;
  background:var(--accent-soft);
  color:var(--accent-fg);
}
input[type=file]{display:none}
.drop-zone{
  display:flex;
  flex-direction:column;
  align-items:center;
  justify-content:center;
  text-align:center;
  gap:6px;
  width:100%;
  min-height:112px;
  padding:18px 14px;
  border-radius:12px;
  border:1.5px dashed var(--border);
  background:var(--surface-2);
  cursor:pointer;
  transition:border-color .15s,background .15s,transform .12s;
}
.drop-zone:hover,.drop-zone.drag-over,.drop-zone.paste-flash{
  border-color:var(--accent);
  background:var(--accent-soft);
}
.drop-zone.drag-over{transform:scale(1.01)}
.drop-title{font-size:14px;font-weight:600;color:var(--fg)}
.drop-sub{font-size:12px;color:var(--fg-sub)}
.queue-summary{
  font-size:12px;
  font-weight:600;
  color:var(--accent-fg);
  background:var(--accent-soft);
  padding:2px 8px;
  border-radius:99px;
}
.queue-empty{
  font-size:13px;
  color:var(--fg-sub);
  text-align:center;
  padding:12px 8px;
  background:var(--surface-2);
  border-radius:10px;
}
.queue-list{display:flex;flex-direction:column;gap:8px;list-style:none}
.queue-item{
  display:flex;
  align-items:center;
  justify-content:space-between;
  gap:10px;
  padding:9px 11px;
  border-radius:10px;
  background:var(--surface-2);
  border:1px solid var(--border);
}
.queue-main{display:flex;align-items:center;gap:10px;min-width:0;flex:1}
.queue-thumb{
  width:38px;
  height:38px;
  border-radius:8px;
  object-fit:cover;
  flex-shrink:0;
  background:var(--surface);
  border:1px solid var(--border);
}
.queue-kind{
  width:38px;
  height:38px;
  border-radius:8px;
  display:flex;
  align-items:center;
  justify-content:center;
  flex-shrink:0;
  font-size:11px;
  font-weight:700;
  background:var(--accent-soft);
  color:var(--accent-fg);
}
.queue-info{display:flex;flex-direction:column;gap:2px;min-width:0;flex:1}
.queue-title{
  font-size:13px;
  font-weight:500;
  color:var(--fg);
  white-space:nowrap;
  overflow:hidden;
  text-overflow:ellipsis;
}
.queue-meta{font-size:12px;color:var(--fg-sub);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.queue-right{display:flex;align-items:center;gap:6px;flex-shrink:0}
.pill{
  font-size:11px;
  font-weight:600;
  padding:3px 8px;
  border-radius:99px;
  white-space:nowrap;
}
.pill-queued{background:var(--surface-hover);color:var(--fg-sub)}
.pill-sending{background:var(--accent-soft);color:var(--accent-fg)}
.pill-sent{background:var(--ok-soft);color:var(--ok-fg)}
.pill-error{background:var(--err-soft);color:var(--err-fg)}
#shared-box{
  background:var(--surface-2);
  border:1px solid var(--border);
  border-radius:10px;
  padding:12px;
  font-size:14px;
  word-break:break-word;
  white-space:pre-wrap;
  min-height:46px;
  color:var(--fg-sub);
  margin-bottom:10px;
}
#shared-box.has-content{color:var(--fg)}
#shared-box img{max-width:100%;max-height:320px;border-radius:8px;display:block;margin-bottom:8px}
.shared-actions{display:flex;gap:8px;flex-wrap:wrap}
.shared-actions button{flex:1;min-width:132px}
#status{
  font-size:13px;
  text-align:center;
  min-height:22px;
  margin-top:4px;
  color:var(--fg-sub);
  font-weight:500;
}
.hidden{display:none!important}
@media (max-width:460px){
  body{padding:14px 12px 26px}
  .action-row button{width:100%}
}
</style>
</head>
<body>
<header>
  <div class="brand">
    <h1 id="page-title">ClipboardX Quick Drop</h1>
    <div class="session-meta">
      <span class="live-dot" aria-hidden="true"></span>
      <span id="session-badge"></span>
    </div>
  </div>
  <div class="lang-switch" role="group" aria-label="Language">
    <button type="button" class="lang-btn" id="lang-zh" aria-pressed="true">中</button>
    <button type="button" class="lang-btn" id="lang-en" aria-pressed="false">EN</button>
  </div>
</header>

<section class="card">
  <div class="card-head">
    <h2 id="sec-text-title"></h2>
    <span class="card-hint" id="sec-text-hint"></span>
  </div>
  <textarea id="txt" autocomplete="off" spellcheck="false"></textarea>
  <div class="action-row">
    <span class="kbd-hint" id="kbd-hint"></span>
    <button type="button" id="send-txt"></button>
  </div>
</section>

<section class="card">
  <div class="card-head">
    <h2 id="sec-img-title"></h2>
    <span class="card-hint" id="sec-img-limit"></span>
  </div>
  <label class="drop-zone" id="drop-zone" for="img-in">
    <span class="drop-title" id="drop-title"></span>
    <span class="drop-sub" id="drop-sub"></span>
  </label>
  <input id="img-in" type="file" accept="image/*" multiple>
</section>

<section class="card" id="history-card">
  <div class="card-head">
    <div style="display:flex;align-items:center;gap:8px;min-width:0">
      <h2 id="sec-queue-title"></h2>
      <span class="queue-summary hidden" id="queue-summary"></span>
    </div>
    <button type="button" class="btn-ghost hidden" id="clear-history"></button>
  </div>
  <div class="queue-empty" id="queue-empty"></div>
  <ul class="queue-list hidden" id="queue-list"></ul>
</section>

<section class="card">
  <div class="card-head">
    <h2 id="sec-desktop-title"></h2>
  </div>
  <div id="shared-box"></div>
  <div class="shared-actions">
    <button type="button" class="btn-secondary" id="refresh-cur"></button>
    <button type="button" class="btn-secondary hidden" id="copy-cur"></button>
  </div>
</section>

<div id="status" role="status" aria-live="polite"></div>

<script>
const BASE=__CBX_BASE__;
const MAX_BODY_BYTES=__CBX_MAX_BODY_BYTES__;
const MAX_IMAGE_DIM=__CBX_MAX_IMAGE_DIM__;
const MAX_BODY_MIB=Math.max(1,Math.round(MAX_BODY_BYTES/1048576));
const MAX_HISTORY_ITEMS=30;
const IMAGE_EXT_RE=/\.(png|jpe?g|webp|gif|bmp|ico|tiff?)$/i;

const I18N={
  zh:{
    docTitle:"ClipboardX 局域网秒传 · Quick Drop",
    heading:"ClipboardX 局域网秒传",
    sessionBadge:"局域网直连 · 临时一次性会话",
    secTextTitle:"1. 发送文字或代码到桌面",
    secTextHint:"支持连续发送多条",
    txtPlaceholder:"输入或粘贴文字、链接、验证码…（Ctrl/Cmd+Enter 快速连发；直接 Ctrl/Cmd+V 也可粘贴截图）",
    kbdHint:"快捷键：Ctrl / Cmd + Enter 连发",
    sendTextBtn:"发送到桌面",
    secImgTitle:"2. 发送图片或截图",
    secImgLimit:"单图上限 "+MAX_BODY_MIB+" MiB · "+MAX_IMAGE_DIM+" px",
    dropTitle:"点击选择图片 / 拖拽多图至此 / 直接 Ctrl+V 粘贴截图",
    dropSub:"支持手机相册多选与 PC 连贴多图，按顺序逐张送达桌面剪贴板",
    dropActive:"松开鼠标立即加入发送队列",
    secQueueTitle:"3. 本次会话发送记录",
    clearHistory:"清空记录",
    queueEmpty:"尚未发送任何内容；可连续发多条文字或多张图片。",
    secDesktopTitle:"4. 获取桌面当前剪贴板",
    sharedIdle:"点击下方按钮拉取桌面当前选中的剪贴板内容。",
    sharedEmpty:"桌面端暂未共享剪贴板内容。",
    refreshCurBtn:"拉取桌面剪贴板",
    copyCurBtn:"复制文字",
    downloadPng:(w,h)=>"下载原图 PNG ("+w+"×"+h+")",
    statusEmptyText:"请先输入文字内容",
    statusQueuedText:"已加入队列，可继续输入下一条",
    statusQueuedImages:(n)=>"已将 "+n+" 张图片加入顺序发送队列",
    statusIgnoredNonImage:(n)=>"已跳过 "+n+" 个非图片文件",
    statusNoImageDropped:"未检测到可上传的图片文件",
    statusPastedTextReady:"已将剪贴板文字填入输入框，按 Ctrl/Cmd+Enter 发送",
    statusDeliveredText:"文字已送达桌面剪贴板",
    statusDeliveredImage:(w,h)=>w&&h?"图片已送达桌面（"+w+"×"+h+"）":"图片已送达桌面剪贴板",
    statusQueueDone:(ok,err)=>err>0?"队列处理完成：成功 "+ok+" 条，失败 "+err+" 条":"队列全部送达（共 "+ok+" 条）",
    statusCopiedDesktop:"已复制桌面剪贴板文字",
    statusCopyFallbackHint:"已拉取桌面文字（当前非 HTTPS 环境，请手动选择复制）",
    statusFetchFailed:(code)=>"拉取失败（HTTP "+code+"）",
    statusNetworkErr:"连接中断或临时会话已关闭",
    pillQueued:"排队中",
    pillSending:"发送中…",
    pillSent:"已送达",
    pillError:"失败",
    retryBtn:"重试",
    summaryCounts:(sent,pending,failed)=>{
      const parts=[];
      if(sent>0)parts.push("已送达 "+sent);
      if(pending>0)parts.push("队列中 "+pending);
      if(failed>0)parts.push("失败 "+failed);
      return parts.join(" · ");
    },
    kindText:"文字",
    pastedImageName:(t)=>"剪贴板图片 "+t+".png",
    charsCount:(n)=>n+" 字符",
    errEmptyFile:"图片文件为空",
    errTooLarge:"超过 "+MAX_BODY_MIB+" MiB 单图上限",
    errSessionExpired:"会话已过期或口令无效（403）",
    errPayloadTooLarge:"文件超过 "+MAX_BODY_MIB+" MiB 上限（413）",
    errBadImage:"图片格式不支持或尺寸超 "+MAX_IMAGE_DIM+" px（400）",
    errBadText:"文本内容无效（400）",
    errBusy:"连接繁忙，请点击重试（503）",
    errTimeout:"上传超时，请点击重试（408）",
    errHttp:(c)=>"发送失败（HTTP "+c+"）",
    errNet:"网络断开或桌面端已关闭会话"
  },
  en:{
    docTitle:"ClipboardX Quick Drop",
    heading:"ClipboardX Quick Drop",
    sessionBadge:"LAN Direct · Ephemeral Session",
    secTextTitle:"1. Send Text or Code to Desktop",
    secTextHint:"Multi-send ready",
    txtPlaceholder:"Type or paste text, URL, or code… (Ctrl/Cmd+Enter to send; Ctrl/Cmd+V also pastes screenshots)",
    kbdHint:"Shortcut: Ctrl / Cmd + Enter",
    sendTextBtn:"Send Text",
    secImgTitle:"2. Send Photos or Screenshots",
    secImgLimit:"Up to "+MAX_BODY_MIB+" MiB · "+MAX_IMAGE_DIM+" px",
    dropTitle:"Click to choose / Drag & drop images / Press Ctrl+V to paste",
    dropSub:"Supports multi-select and sequential batch upload directly to desktop clipboard",
    dropActive:"Release to queue images for upload",
    secQueueTitle:"3. Session Send Log",
    clearHistory:"Clear",
    queueEmpty:"Nothing sent yet. Queue multiple texts or images continuously.",
    secDesktopTitle:"4. Desktop Shared Clip",
    sharedIdle:"Tap refresh to fetch the current desktop clip.",
    sharedEmpty:"No clip shared from desktop yet.",
    refreshCurBtn:"Fetch Desktop Clip",
    copyCurBtn:"Copy Text",
    downloadPng:(w,h)=>"Download Original PNG ("+w+"x"+h+")",
    statusEmptyText:"Enter text first",
    statusQueuedText:"Queued — ready for the next item",
    statusQueuedImages:(n)=>"Queued "+n+" image"+(n>1?"s":"")+" for sequential upload",
    statusIgnoredNonImage:(n)=>"Skipped "+n+" non-image file"+(n>1?"s":""),
    statusNoImageDropped:"No supported image files found",
    statusPastedTextReady:"Pasted text into input — press Ctrl/Cmd+Enter to send",
    statusDeliveredText:"Delivered to desktop clipboard",
    statusDeliveredImage:(w,h)=>w&&h?"Image delivered ("+w+"x"+h+")":"Image delivered to desktop",
    statusQueueDone:(ok,err)=>err>0?"Queue finished: "+ok+" delivered, "+err+" failed":"All "+ok+" items delivered",
    statusCopiedDesktop:"Copied desktop text",
    statusCopyFallbackHint:"Desktop text loaded (select manually to copy over HTTP)",
    statusFetchFailed:(code)=>"Fetch failed (HTTP "+code+")",
    statusNetworkErr:"Connection closed or session expired",
    pillQueued:"Queued",
    pillSending:"Sending…",
    pillSent:"Delivered",
    pillError:"Failed",
    retryBtn:"Retry",
    summaryCounts:(sent,pending,failed)=>{
      const parts=[];
      if(sent>0)parts.push(sent+" sent");
      if(pending>0)parts.push(pending+" queued");
      if(failed>0)parts.push(failed+" failed");
      return parts.join(" · ");
    },
    kindText:"TXT",
    pastedImageName:(t)=>"Pasted image "+t+".png",
    charsCount:(n)=>n+" chars",
    errEmptyFile:"Image file is empty",
    errTooLarge:"Exceeds "+MAX_BODY_MIB+" MiB limit",
    errSessionExpired:"Session expired or invalid token (403)",
    errPayloadTooLarge:"Exceeds "+MAX_BODY_MIB+" MiB limit (413)",
    errBadImage:"Unsupported image or exceeds "+MAX_IMAGE_DIM+" px (400)",
    errBadText:"Invalid text payload (400)",
    errBusy:"Server busy, tap retry (503)",
    errTimeout:"Upload timed out, tap retry (408)",
    errHttp:(c)=>"Send failed (HTTP "+c+")",
    errNet:"Network error or desktop closed session"
  }
};

function detectInitialLang(){
  try{
    const qs=new URLSearchParams(window.location.search);
    const param=(qs.get("lang")||"").toLowerCase();
    if(param.startsWith("zh"))return "zh";
    if(param.startsWith("en"))return "en";
    const saved=window.localStorage.getItem("cbx_quick_drop_lang");
    if(saved==="zh"||saved==="en")return saved;
  }catch(_){}
  const nav=(navigator.language||navigator.userLanguage||"en").toLowerCase();
  return nav.startsWith("zh")?"zh":"en";
}

let lang=detectInitialLang();
let sharedState={mode:"idle",text:"",width:0,height:0,imageUrl:""};
let dragDepth=0;
let nextItemId=1;
const historyItems=[];
const sendQueue=[];
let draining=false;

const $=id=>document.getElementById(id);
const stEl=$("status");
const txtEl=$("txt");
const dropZone=$("drop-zone");
const imgInput=$("img-in");
const queueList=$("queue-list");
const queueEmpty=$("queue-empty");
const queueSummary=$("queue-summary");
const clearHistoryBtn=$("clear-history");
const sharedBox=$("shared-box");
const copyCurBtn=$("copy-cur");

function t(){return I18N[lang]||I18N.en;}

function setStatus(text,tone){
  stEl.textContent=text;
  if(tone==="ok")stEl.style.color="var(--ok-fg)";
  else if(tone==="err")stEl.style.color="var(--err-fg)";
  else if(tone==="warn")stEl.style.color="var(--warn-fg)";
  else stEl.style.color="var(--fg-sub)";
}

function fmtBytes(n){
  if(n<1024)return n+" B";
  if(n<1048576)return (n/1024).toFixed(1)+" KB";
  return (n/1048576).toFixed(2)+" MB";
}

function nowStamp(){
  const d=new Date();
  const p=v=>String(v).padStart(2,"0");
  return p(d.getHours())+":"+p(d.getMinutes())+":"+p(d.getSeconds());
}

function isImageFile(file){
  if(!file)return false;
  if(file.type&&file.type.toLowerCase().startsWith("image/"))return true;
  return IMAGE_EXT_RE.test(file.name||"");
}

function applyLang(){
  const d=t();
  document.documentElement.lang=lang==="zh"?"zh-CN":"en";
  document.title=d.docTitle;
  $("page-title").textContent=d.heading;
  $("session-badge").textContent=d.sessionBadge;
  $("lang-zh").setAttribute("aria-pressed",String(lang==="zh"));
  $("lang-en").setAttribute("aria-pressed",String(lang==="en"));
  $("sec-text-title").textContent=d.secTextTitle;
  $("sec-text-hint").textContent=d.secTextHint;
  txtEl.placeholder=d.txtPlaceholder;
  $("kbd-hint").textContent=d.kbdHint;
  $("send-txt").textContent=d.sendTextBtn;
  $("sec-img-title").textContent=d.secImgTitle;
  $("sec-img-limit").textContent=d.secImgLimit;
  $("drop-title").textContent=dragDepth>0?d.dropActive:d.dropTitle;
  $("drop-sub").textContent=d.dropSub;
  $("sec-queue-title").textContent=d.secQueueTitle;
  clearHistoryBtn.textContent=d.clearHistory;
  queueEmpty.textContent=d.queueEmpty;
  $("sec-desktop-title").textContent=d.secDesktopTitle;
  $("refresh-cur").textContent=d.refreshCurBtn;
  copyCurBtn.textContent=d.copyCurBtn;
  renderSharedBox();
  renderHistory();
}

function switchLang(next){
  if(next!=="zh"&&next!=="en")return;
  lang=next;
  try{window.localStorage.setItem("cbx_quick_drop_lang",next);}catch(_){}
  applyLang();
}

$("lang-zh").onclick=()=>switchLang("zh");
$("lang-en").onclick=()=>switchLang("en");

function formatError(item){
  const d=t();
  const key=item.errorKey;
  if(key==="emptyFile")return d.errEmptyFile;
  if(key==="tooLarge")return d.errTooLarge;
  if(key==="http403")return d.errSessionExpired;
  if(key==="http413")return d.errPayloadTooLarge;
  if(key==="http400")return item.kind==="image"?d.errBadImage:d.errBadText;
  if(key==="http503")return d.errBusy;
  if(key==="http408")return d.errTimeout;
  if(key==="http")return d.errHttp(item.errorCode||0);
  if(key==="net")return d.errNet;
  return "";
}

function renderHistory(){
  const d=t();
  if(historyItems.length===0){
    queueEmpty.classList.remove("hidden");
    queueList.classList.add("hidden");
    queueSummary.classList.add("hidden");
    clearHistoryBtn.classList.add("hidden");
    return;
  }
  queueEmpty.classList.add("hidden");
  queueList.classList.remove("hidden");
  clearHistoryBtn.classList.remove("hidden");

  let sent=0,pending=0,failed=0;
  for(const it of historyItems){
    if(it.status==="sent")sent++;
    else if(it.status==="error")failed++;
    else pending++;
  }
  const summaryText=d.summaryCounts(sent,pending,failed);
  queueSummary.textContent=summaryText;
  queueSummary.classList.toggle("hidden",!summaryText);

  queueList.textContent="";
  for(const item of historyItems){
    const li=document.createElement("li");
    li.className="queue-item";

    const main=document.createElement("div");
    main.className="queue-main";

    if(item.kind==="image"&&item.previewUrl){
      const img=document.createElement("img");
      img.className="queue-thumb";
      img.src=item.previewUrl;
      img.alt="";
      main.appendChild(img);
    }else{
      const badge=document.createElement("div");
      badge.className="queue-kind";
      badge.textContent=item.kind==="image"?"IMG":d.kindText;
      main.appendChild(badge);
    }

    const info=document.createElement("div");
    info.className="queue-info";

    const title=document.createElement("div");
    title.className="queue-title";
    title.textContent=item.title;

    const meta=document.createElement("div");
    meta.className="queue-meta";
    const metaParts=[item.time];
    if(item.kind==="image"){
      metaParts.push(fmtBytes(item.byteSize));
      if(item.dims)metaParts.push(item.dims);
    }else{
      metaParts.push(d.charsCount(item.charCount));
    }
    if(item.status==="error"){
      const errTxt=formatError(item);
      if(errTxt)metaParts.push(errTxt);
    }
    meta.textContent=metaParts.join(" · ");

    info.appendChild(title);
    info.appendChild(meta);
    main.appendChild(info);

    const right=document.createElement("div");
    right.className="queue-right";

    const pill=document.createElement("span");
    pill.className="pill pill-"+item.status;
    pill.textContent=
      item.status==="queued"?d.pillQueued:
      item.status==="sending"?d.pillSending:
      item.status==="sent"?d.pillSent:d.pillError;
    right.appendChild(pill);

    if(item.status==="error"&&item.payload!=null){
      const retry=document.createElement("button");
      retry.type="button";
      retry.className="btn-mini";
      retry.textContent=d.retryBtn;
      retry.onclick=()=>retryItem(item);
      right.appendChild(retry);
    }

    li.appendChild(main);
    li.appendChild(right);
    queueList.appendChild(li);
  }
}

function pushHistoryItem(item){
  historyItems.unshift(item);
  while(historyItems.length>MAX_HISTORY_ITEMS){
    const removed=historyItems.pop();
    if(removed&&removed.previewUrl){
      try{URL.revokeObjectURL(removed.previewUrl);}catch(_){}
    }
  }
  renderHistory();
}

function clearHistory(){
  for(const it of historyItems){
    if(it.previewUrl){
      try{URL.revokeObjectURL(it.previewUrl);}catch(_){}
    }
  }
  historyItems.length=0;
  renderHistory();
}
clearHistoryBtn.onclick=clearHistory;

function enqueueText(raw){
  const d=t();
  if(!raw||!raw.trim()){
    setStatus(d.statusEmptyText,"err");
    return false;
  }
  const singleLine=raw.trim().replace(/\s+/g," ");
  const item={
    id:nextItemId++,
    kind:"text",
    title:singleLine.length>72?singleLine.slice(0,72)+"…":singleLine,
    charCount:raw.length,
    time:nowStamp(),
    status:"queued",
    payload:raw,
    errorKey:null,
    errorCode:0
  };
  pushHistoryItem(item);
  sendQueue.push(item);
  setStatus(d.statusQueuedText,"neutral");
  drainQueue();
  return true;
}

function enqueueImages(files,fromPaste){
  const d=t();
  const valid=[];
  let skipped=0;
  for(const f of files){
    if(isImageFile(f))valid.push(f);
    else skipped++;
  }
  if(valid.length===0){
    setStatus(skipped>0?d.statusIgnoredNonImage(skipped):d.statusNoImageDropped,"warn");
    return 0;
  }
  const stamp=nowStamp();
  let queuedCount=0;
  for(const file of valid){
    let previewUrl="";
    try{previewUrl=URL.createObjectURL(file);}catch(_){}
    const label=file.name&&file.name.trim()?file.name.trim():d.pastedImageName(stamp);
    const item={
      id:nextItemId++,
      kind:"image",
      title:label,
      byteSize:file.size||0,
      dims:"",
      time:stamp,
      status:"queued",
      previewUrl,
      payload:file,
      errorKey:null,
      errorCode:0
    };
    if(!file.size){
      item.status="error";
      item.errorKey="emptyFile";
      item.payload=null;
      pushHistoryItem(item);
      continue;
    }
    if(file.size>MAX_BODY_BYTES){
      item.status="error";
      item.errorKey="tooLarge";
      item.payload=null;
      pushHistoryItem(item);
      continue;
    }
    pushHistoryItem(item);
    sendQueue.push(item);
    queuedCount++;
  }
  if(fromPaste){
    dropZone.classList.add("paste-flash");
    setTimeout(()=>dropZone.classList.remove("paste-flash"),380);
  }
  if(queuedCount>0){
    const note=skipped>0
      ?d.statusQueuedImages(queuedCount)+" · "+d.statusIgnoredNonImage(skipped)
      :d.statusQueuedImages(queuedCount);
    setStatus(note,"neutral");
    drainQueue();
  }else{
    const onlyEmpty=valid.every(f=>!f.size);
    setStatus(onlyEmpty?d.errEmptyFile:d.errTooLarge,"err");
  }
  return queuedCount;
}

function retryItem(item){
  if(item.status!=="error"||item.payload==null)return;
  item.status="queued";
  item.errorKey=null;
  item.errorCode=0;
  item.time=nowStamp();
  sendQueue.push(item);
  renderHistory();
  drainQueue();
}

function mapHttpError(status){
  if(status===403)return "http403";
  if(status===413)return "http413";
  if(status===400)return "http400";
  if(status===503)return "http503";
  if(status===408)return "http408";
  return "http";
}

async function uploadSingleItem(item){
  item.status="sending";
  renderHistory();
  try{
    let resp;
    if(item.kind==="text"){
      resp=await fetch(BASE+"/text",{
        method:"POST",
        headers:{"Content-Type":"text/plain; charset=utf-8"},
        body:item.payload
      });
    }else{
      const buf=await item.payload.arrayBuffer();
      resp=await fetch(BASE+"/image",{
        method:"POST",
        headers:{"Content-Type":item.payload.type||"application/octet-stream"},
        body:buf
      });
    }
    if(resp.ok){
      let w=0,h=0;
      try{
        const data=await resp.json();
        if(data&&data.width&&data.height){
          w=data.width;
          h=data.height;
          item.dims=w+"×"+h;
        }
      }catch(_){}
      item.status="sent";
      item.payload=null;
      renderHistory();
      const d=t();
      setStatus(item.kind==="image"?d.statusDeliveredImage(w,h):d.statusDeliveredText,"ok");
      return true;
    }
    item.status="error";
    item.errorKey=mapHttpError(resp.status);
    item.errorCode=resp.status;
    renderHistory();
    setStatus(formatError(item),"err");
    return false;
  }catch(_){
    item.status="error";
    item.errorKey="net";
    item.errorCode=0;
    renderHistory();
    setStatus(t().errNet,"err");
    return false;
  }
}

async function drainQueue(){
  if(draining)return;
  draining=true;
  let batchOk=0,batchErr=0;
  try{
    while(sendQueue.length>0){
      const next=sendQueue.shift();
      if(!next||next.status!=="queued")continue;
      const ok=await uploadSingleItem(next);
      if(ok)batchOk++;
      else batchErr++;
    }
    if(batchOk+batchErr>1){
      setStatus(t().statusQueueDone(batchOk,batchErr),batchErr>0?"warn":"ok");
    }
  }finally{
    draining=false;
    if(sendQueue.length>0)drainQueue();
  }
}

function submitTextInput(){
  const raw=txtEl.value;
  if(enqueueText(raw)){
    txtEl.value="";
    txtEl.focus();
  }
}

$("send-txt").onclick=submitTextInput;

txtEl.addEventListener("keydown",e=>{
  if((e.ctrlKey||e.metaKey)&&e.key==="Enter"&&!e.isComposing){
    e.preventDefault();
    submitTextInput();
  }
});

imgInput.addEventListener("change",e=>{
  const files=Array.from(e.target.files||[]);
  e.target.value="";
  if(files.length>0)enqueueImages(files,false);
});

window.addEventListener("paste",e=>{
  const cd=e.clipboardData;
  if(!cd)return;
  const imageFiles=[];
  if(cd.items&&cd.items.length>0){
    for(const item of Array.from(cd.items)){
      if(item.kind==="file"&&item.type&&item.type.toLowerCase().startsWith("image/")){
        const f=item.getAsFile();
        if(f)imageFiles.push(f);
      }
    }
  }
  if(imageFiles.length===0&&cd.files&&cd.files.length>0){
    for(const f of Array.from(cd.files)){
      if(isImageFile(f))imageFiles.push(f);
    }
  }
  if(imageFiles.length>0){
    e.preventDefault();
    enqueueImages(imageFiles,true);
    return;
  }
  if(document.activeElement===txtEl)return;
  const plain=cd.getData("text/plain");
  if(plain){
    e.preventDefault();
    txtEl.value=txtEl.value?txtEl.value+"\n"+plain:plain;
    txtEl.focus();
    setStatus(t().statusPastedTextReady,"neutral");
  }
});

function setDragHighlight(active){
  dropZone.classList.toggle("drag-over",active);
  $("drop-title").textContent=active?t().dropActive:t().dropTitle;
}

window.addEventListener("dragenter",e=>{
  if(!e.dataTransfer||!Array.from(e.dataTransfer.types||[]).includes("Files"))return;
  e.preventDefault();
  dragDepth++;
  setDragHighlight(true);
});

window.addEventListener("dragover",e=>{
  e.preventDefault();
  if(e.dataTransfer)e.dataTransfer.dropEffect="copy";
});

window.addEventListener("dragleave",e=>{
  if(e.relatedTarget===null){
    dragDepth=0;
    setDragHighlight(false);
    return;
  }
  if(dragDepth>0)dragDepth--;
  if(dragDepth===0)setDragHighlight(false);
});

window.addEventListener("blur",()=>{
  if(dragDepth>0){
    dragDepth=0;
    setDragHighlight(false);
  }
});

window.addEventListener("drop",e=>{
  e.preventDefault();
  dragDepth=0;
  setDragHighlight(false);
  const files=Array.from((e.dataTransfer&&e.dataTransfer.files)||[]);
  if(files.length>0)enqueueImages(files,false);
});

function renderSharedBox(){
  const d=t();
  sharedBox.textContent="";
  sharedBox.classList.remove("has-content");
  copyCurBtn.classList.add("hidden");
  if(sharedState.mode==="idle"){
    sharedBox.textContent=d.sharedIdle;
  }else if(sharedState.mode==="empty"){
    sharedBox.textContent=d.sharedEmpty;
  }else if(sharedState.mode==="text"){
    sharedBox.classList.add("has-content");
    sharedBox.textContent=sharedState.text;
    copyCurBtn.classList.remove("hidden");
  }else if(sharedState.mode==="image"){
    sharedBox.classList.add("has-content");
    const im=document.createElement("img");
    im.src=sharedState.imageUrl;
    im.alt="Desktop clip";
    const a=document.createElement("a");
    a.href=sharedState.imageUrl;
    a.download="clipboardx.png";
    a.style.color="var(--accent-fg)";
    a.style.fontWeight="600";
    a.textContent=d.downloadPng(sharedState.width,sharedState.height);
    sharedBox.appendChild(im);
    sharedBox.appendChild(a);
  }
}

async function copyTextBestEffort(text){
  if(navigator.clipboard&&navigator.clipboard.writeText){
    try{
      await navigator.clipboard.writeText(text);
      return true;
    }catch(_){}
  }
  try{
    const helper=document.createElement("textarea");
    helper.value=text;
    helper.setAttribute("readonly","");
    helper.style.position="fixed";
    helper.style.opacity="0";
    document.body.appendChild(helper);
    helper.select();
    const ok=document.execCommand("copy");
    document.body.removeChild(helper);
    return !!ok;
  }catch(_){
    return false;
  }
}

copyCurBtn.onclick=async()=>{
  if(sharedState.mode!=="text")return;
  const copied=await copyTextBestEffort(sharedState.text);
  setStatus(copied?t().statusCopiedDesktop:t().statusCopyFallbackHint,copied?"ok":"warn");
};

$("refresh-cur").onclick=async()=>{
  try{
    const r=await fetch(BASE+"/current");
    if(!r.ok){
      setStatus(t().statusFetchFailed(r.status),"err");
      return;
    }
    const d=await r.json();
    if(!d.available){
      sharedState={mode:"empty",text:"",width:0,height:0,imageUrl:""};
      renderSharedBox();
      setStatus(t().sharedEmpty,"neutral");
      return;
    }
    if(d.kind==="text"){
      sharedState={mode:"text",text:d.text||"",width:0,height:0,imageUrl:""};
      renderSharedBox();
      const copied=await copyTextBestEffort(sharedState.text);
      setStatus(copied?t().statusCopiedDesktop:t().statusCopyFallbackHint,copied?"ok":"warn");
    }else if(d.kind==="image"){
      sharedState={
        mode:"image",
        text:"",
        width:d.width||0,
        height:d.height||0,
        imageUrl:d.image_url+"?t="+Date.now()
      };
      renderSharedBox();
      setStatus(t().downloadPng(sharedState.width,sharedState.height),"ok");
    }
  }catch(_){
    setStatus(t().statusNetworkErr,"err");
  }
};

applyLang();
</script>
</body>
</html>
"#;

/// Encodes a string into a JavaScript string literal safe for inline `<script>` embedding,
/// escaping HTML tag terminators and Unicode line separators to prevent script-breakout injection.
pub(crate) fn encode_inline_js_string(value: &str) -> String {
    let json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned());
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Renders the self-contained Quick Drop web portal HTML bound strictly to the active one-time
/// session `token` and server upload ceilings (`max_body_bytes`, `max_image_dim`).
pub(crate) fn render_portal_html(token: &str, max_body_bytes: usize, max_image_dim: u32) -> String {
    let base_literal = encode_inline_js_string(&format!("/d/{token}"));
    PORTAL_HTML_TEMPLATE
        .replace("__CBX_BASE__", &base_literal)
        .replace("__CBX_MAX_BODY_BYTES__", &max_body_bytes.to_string())
        .replace("__CBX_MAX_IMAGE_DIM__", &max_image_dim.to_string())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use crate::lan_drop::{MAX_LAN_DROP_BODY_BYTES, MAX_LAN_DROP_IMAGE_DIM};

    use super::*;

    #[test]
    fn portal_html_embeds_bilingual_controls_paste_drag_drop_and_serial_queue() {
        let token = "0123456789abcdef0123456789abcdef";
        let html = render_portal_html(token, MAX_LAN_DROP_BODY_BYTES, MAX_LAN_DROP_IMAGE_DIM);

        assert!(html.contains("<title>ClipboardX Quick Drop</title>"));
        assert!(html.contains(&format!("const BASE=\"/d/{token}\";")));
        assert!(html.contains(&format!("const MAX_BODY_BYTES={MAX_LAN_DROP_BODY_BYTES};")));
        assert!(html.contains(&format!("const MAX_IMAGE_DIM={MAX_LAN_DROP_IMAGE_DIM};")));
        assert!(!html.contains("__CBX_"));

        // Bilingual UI and navigator.language auto-detection with Zh/EN toggle.
        assert!(html.contains("id=\"lang-zh\""));
        assert!(html.contains("id=\"lang-en\""));
        assert!(html.contains("navigator.language"));
        assert!(html.contains("ClipboardX 局域网秒传"));
        assert!(html.contains("发送到桌面"));
        assert!(html.contains("拉取桌面剪贴板"));

        // PC clipboard paste, global drag-and-drop, and multi-select image input.
        assert!(html.contains("window.addEventListener(\"paste\""));
        assert!(html.contains("clipboardData"));
        assert!(html.contains("if(document.activeElement===txtEl)return;"));
        assert!(html.contains("window.addEventListener(\"dragover\""));
        assert!(html.contains("window.addEventListener(\"drop\""));
        assert!(html.contains("<input id=\"img-in\" type=\"file\" accept=\"image/*\" multiple>"));

        // Continuous multi-send shortcut, strict single-flight FIFO queue, and session log.
        assert!(html.contains("(e.ctrlKey||e.metaKey)&&e.key===\"Enter\""));
        assert!(html.contains("async function drainQueue()"));
        assert!(html.contains("if(draining)return;"));
        assert!(html.contains("id=\"queue-list\""));
        assert!(html.contains("id=\"clear-history\""));

        // Offline zero-external-dependency invariant and zero unsafe innerHTML sinks.
        assert!(!html.contains("http://"));
        assert!(!html.contains("https://"));
        assert!(!html.contains("innerHTML"));
    }

    #[test]
    fn counterexample_script_tag_breakout_token_is_safely_escaped_in_inline_js() {
        let hostile = "abc\"</script><script>alert(1)</script>&\u{2028}\u{2029}";
        let html = render_portal_html(hostile, MAX_LAN_DROP_BODY_BYTES, MAX_LAN_DROP_IMAGE_DIM);

        assert!(!html.contains("<script>alert(1)"));
        assert_eq!(
            html.matches("</script>").count(),
            1,
            "inline portal must contain exactly one closing </script> tag"
        );
        assert!(html.contains("\\u003c/script\\u003e"));
        assert!(html.contains("\\u2028"));
        assert!(html.contains("\\u2029"));
    }

    proptest! {
        #[test]
        fn property_render_portal_html_always_substitutes_placeholders_and_isolates_script_tags(
            raw_token in "[ -~]{0,64}",
            body_limit in 1usize..=67_108_864usize,
            dim_limit in 1u32..=32_768u32,
        ) {
            let html = render_portal_html(&raw_token, body_limit, dim_limit);
            prop_assert!(!html.contains("__CBX_BASE__"));
            prop_assert!(!html.contains("__CBX_MAX_BODY_BYTES__"));
            prop_assert!(!html.contains("__CBX_MAX_IMAGE_DIM__"));
            prop_assert_eq!(html.matches("<script>").count(), 1);
            prop_assert_eq!(html.matches("</script>").count(), 1);
            prop_assert!(!html.contains("http://"));
            prop_assert!(!html.contains("https://"));
            prop_assert!(!html.contains("innerHTML"));
        }
    }
}
