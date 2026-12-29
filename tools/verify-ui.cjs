// Run with Node.js and Playwright. Only the disposable fixture can receive writes.
const { chromium, webkit } = require('playwright')
const { spawn, execFileSync } = require('node:child_process')
const { once } = require('node:events')
const { join } = require('node:path')
const fs = require('node:fs')
const assert = require('node:assert/strict')
const afs = fs.realpathSync(process.argv[2])
const base = fs.realpathSync(fs.mkdtempSync(join(require('node:os').tmpdir(), 'afs-ui-')))
const alias=join(base,'alias')
if (process.argv.includes('--alias')) fs.symlinkSync(base,alias)
const env = { ...process.env, HOME: base, AETHERFS_HOME: join(process.argv.includes('--alias') ? alias : base,'home'),
  CODEX_HOME: join(base,'codex'), GIT_CONFIG_GLOBAL:'/dev/null', GIT_CONFIG_NOSYSTEM:'1',
  GIT_AUTHOR_NAME:'test', GIT_COMMITTER_NAME:'test', GIT_AUTHOR_EMAIL:'test@example.invalid',
  GIT_COMMITTER_EMAIL:'test@example.invalid' }
for (const k of Object.keys(env)) {
  if (/^AETHERFS_(HOST|WS|MANAGED|SHORTCUTS)|^GIT_(DIR|COMMON_DIR|WORK_TREE|INDEX_FILE|OBJECT_DIRECTORY|ALTERNATE_OBJECT_DIRECTORIES|CONFIG_(KEY|VALUE|COUNT|PARAMETERS))/.test(k)) delete env[k]
}
const run = (...args) => JSON.parse(execFileSync(afs,['--json',...args],{cwd:base,env}))
const git = (cwd,...args) => execFileSync('git',args,{cwd,env}).toString().trim()
let server, browser
async function main() {
  const checkDelivery=process.argv.includes('--delivery')
  const checkAssets=process.argv.includes('--assets')
  const checkLifecycle=process.argv.includes('--lifecycle')
  const checkMove=process.argv.includes('--move')
  const checkHarness=process.argv.includes('--harness')
  if(checkHarness)env.AETHERFS_TEST_LAUNCH_AGENT_MOCK='1'
  const src = join(base,'project')
  fs.mkdirSync(src)
  git(src,'init','-qb','main')
  fs.writeFileSync(join(src,'player.js'),'const rate = 1\n')
  git(src,'add','-A')
  git(src,'commit','-qm','start')
  const create = name => run('spawn','--from',src,'--name',name)
  const alpha = create('Alpha'), beta = create('Beta')
  const a=alpha.workspace.ws_id, b=beta.workspace.ws_id
  const pa=alpha.paths.work, pb=beta.paths.work
  fs.writeFileSync(join(pa,'player.js'),'const rate = 2\n')
  fs.writeFileSync(join(pb,'player.js'),'const rate = 3\n')
  git(pb,'add','-A')
  git(pb,'commit','-qm','new rate')
  fs.mkdirSync(join(pb,'artifacts'),{recursive:true})
  fs.writeFileSync(join(pb,'artifacts','report.md'),'Version one')
  run('publish','--ws',b,'report.md','--title','Report')
  fs.writeFileSync(join(pb,'artifacts','report.md'),'Version two')
  const delivery = run('delivery','create','--ws',b,'--title','Test release','--evidence','fixture passed')
  const report = run('spawn','--name','Writing')
  fs.writeFileSync(join(report.paths.work,'artifacts','说明.md'),'# 发布说明\n\n验收数据')
  run('publish','--ws',report.workspace.ws_id,'说明.md','--title','交互说明')
  const suite=join(base,'suite')
  fs.mkdirSync(suite)
  for (const name of ['audio','captions','unchanged']) {
    const dir=join(suite,name)
    fs.mkdirSync(dir)
    git(dir,'init','-qb','main')
    fs.writeFileSync(join(dir,'模块.js'),'const mode = 0\n')
    git(dir,'add','-A')
    git(dir,'commit','-qm','base')
  }
  const multi=run('spawn','--from',suite,'--name','Suite')
  for(const name of ['audio','captions']) fs.writeFileSync(join(multi.paths.work,name,'模块.js'),'const mode = 1\n')
  git(join(multi.paths.work,'captions'),'commit','-qam','captions')
  // Exercise the real open API while keeping Finder out of the test fixture.
  const uiDir = join(base,'ui')
  fs.mkdirSync(uiDir)
  // Only publish a complete result. Creation and the first write can race the observer.
  fs.writeFileSync(join(uiDir,'open'), '#!/bin/sh\ntmp="$HOME/finder-target.$$"\nprintf "%s" "$1" > "$tmp" && /bin/mv "$tmp" "$HOME/finder-target"\n', {mode:0o755})
  const relativeHome=process.argv.includes('--alias')?'../alias/home':'../home'
  server = spawn(afs,['--home',relativeHome,'--json','ui','--port','0'],{
    env:{...env,PATH:uiDir+':'+env.PATH},cwd:uiDir
  })
  const {url} = JSON.parse((await once(server.stdout,'data'))[0])
  const engine=process.argv.includes('--webkit') ? webkit : chromium
  browser=await engine.launch()
  const page=await browser.newPage({viewport:{width:1280,height:850},locale:'zh-CN'})
  page.setDefaultTimeout(7000)
  const errors=[], writes=[], requests=[]
  let deny='', delay='', release, delayed
  const hold = suffix => {
    delay=suffix
    delayed = new Promise(r=>{release=r})
  }
  const resume=()=>{ delay=''; release() }
  page.on('pageerror',e=>errors.push(e.message))
  await page.route('**/*', async route=>{
    const req=route.request(), path=new URL(req.url()).pathname
    requests.push(path)
    if(new URL(req.url()).origin!==new URL(url).origin) return route.abort()
    if(path.endsWith('/sessions'))return route.fulfill({json:{sessions:[]}})
    if(checkDelivery && /^\/api\/deliveries\/del-[0-9a-f]+\/apply\/(preview|confirm)$/.test(path)) {
      const body=req.postDataJSON()
      if(body.target_dir && (!body.target_dir.startsWith(base+'/')||body.target_dir.includes('..')))return route.abort()
      return route.continue()
    }
    if(checkHarness && path.endsWith('/launch-agent')) return route.continue()
    if(checkLifecycle && (path==='/api/workspaces/'+b+'/deliveries'||path==='/api/deliveries/'+delivery.delivery.delivery_id+'/revoke')) return route.continue()
    if(checkMove && /^\/api\/workspaces\/ws-[a-f0-9]+\/move$/.test(path)) return route.continue()
    if(checkHarness && path==='/api/agents') return route.continue()
    if(path==='/api/agents')return route.fulfill({json:{agents:[{id:'codex',name:'Codex',desktop_app_installed:true,
      cli_binaries:[{path:'demo',version:'1',origin:'standalone_cli'}],supports_cwd_deeplink:true}]}})
    if(path===deny)return route.fulfill({status:500,json:{message:'deliberate load failure'}})
    // All paths point to the private test home. Never invoke the native picker or Finder.
    if(checkAssets && /^\/api\/(projects|workspaces)\/[^/]+\/assets(\/[^/]+(\/(mount|unmount|verify|display-name))?)?$/.test(path)) return route.continue()
    if(req.method()!=='GET' && path!=='/api/open' && !path.endsWith('/apply/preview')){
      writes.push({path,body:req.postDataJSON()})
      return route.fulfill({status:409,json:{message:'test intercepted'}})
    }
    if(delay && path.endsWith(delay)){
      const wait=delayed
      const response=await route.fetch()
      await wait
      return route.fulfill({response})
    }
    return route.continue()
  })
  const button=k=>page.locator('[data-action="'+k+'"]').first()
  const select=id=>page.locator('#sidebar [data-select-ws="'+id+'"]').click()
  const ready=()=>button('open-create-delivery').waitFor({state:'visible'})
  if (process.argv.includes('--repo-status')) {
    await checkRepositoryScopes({page,url,button})
    assert.deepEqual(errors,[])
    assert.deepEqual(writes,[])
    return
  }
  if (checkLifecycle) {
    const did=delivery.delivery.delivery_id
    const save=async title=>{
      await button('open-create-delivery').click()
      await page.fill('#md_title',title)
      await button('submit-delivery').click()
      await page.waitForSelector('#md_title',{state:'detached'})
    }
    const shot=async name=>{
      if(process.env.AFS_TEST_SCREEN_DIR)await page.screenshot({path:join(process.env.AFS_TEST_SCREEN_DIR,name+'.png'),animations:'disabled'})
    }
    const count=()=>run('status','--ws',b).snapshots.length
    const preview=run('apply','--delivery',did,'--target',join(base,'no-export'),'--dry-run')
    const before=count()
    const revoke='[data-revoke-delivery="'+did+'"]'
    try {
      await page.goto(url+'#/ws/'+b+'/deliveries')
      await page.waitForSelector('.ds-receipt[data-stage="planned"]')
      await save('Just a title')
      await page.locator('#toastRoot [role=status]').filter({hasText:/未新增存档/}).waitFor()
      assert.equal(count(),before)
      assert.equal(run('delivery','list','--ws',b).count,1)
      await page.click(revoke)
      await page.keyboard.press('Escape')
      assert.equal(run('delivery','show',did).delivery.status,'frozen')
      await page.click(revoke)
      await shot('revocation-confirm')
      await button('submit-revoke-delivery').click()
      await page.waitForSelector('.ds-receipt[data-stage="revoked"]')
      assert.equal(await page.locator(revoke).count(),0)
      assert.equal(await page.locator('[data-apply-delivery]').count(),0)
      assert.equal(count(),before)
      assert.equal(run('context','--ws',b).latest_delivery,null)
      assert.throws(()=>execFileSync(afs,['apply','--delivery',did,'--confirm',preview.plan_id],
        {cwd:base,env,stdio:'pipe'}),/DELIVERY_REVOKED/)
      assert.ok(!fs.existsSync(join(base,'no-export')))
      await page.reload()
      await page.waitForSelector('.ds-receipt[data-stage="revoked"]')
      await shot('revocation-receipt')
      await page.click('[data-tab="history"]')
      await page.waitForSelector('.ds-history-link [data-stage="revoked"]')
      await page.click('[data-tab="task"]')
      assert.equal(await page.locator('#reviewSource option[value="'+did+'"]').count(),0)
      assert.equal(await button('open-latest-apply').isDisabled(),true)
      await save('Fresh release')
      await page.waitForSelector('.ds-receipt[data-stage="frozen"]')
      assert.equal(count(),before+1)
      assert.equal(await page.locator('[data-select-delivery]').count(),2)
      assert.equal(await page.locator('[data-tab="deliveries"] .count-pill').innerText(),'2')
      const next=run('context','--ws',b).latest_delivery.delivery_id
      assert.notEqual(next,did)
      await page.click('[data-apply-delivery="'+next+'"]')
      assert.equal(await page.locator('#ma_deliveryId option[value="'+did+'"]').count(),0)
      await button('close-modal').click()
      await page.click('[data-select-delivery="'+did+'"]')
      await page.waitForSelector('.ds-receipt[data-stage="revoked"]')
      await button('toggle-theme').click()
      await button('toggle-lang').click()
      assert.match(await page.locator('.ds-receipt').innerText(),/Revoked/)
      await page.setViewportSize({width:390,height:844})
      await page.waitForFunction(()=>document.getElementById('sidebar').getBoundingClientRect().right<1)
      assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1),true)
      await shot('revocation-narrow')
      assert.deepEqual(errors,[])
      assert.deepEqual(writes,[])
      console.log('Duplicate freeze, revoke/cancel, stale plan, history and re-finalization passed')
    } catch(e) {
      await shot('lifecycle-error')
      if(errors.length)console.error(errors)
      throw e
    }
    return
  }
  if (checkMove) {
    const from=run('project','create','Source').project
    const to=run('project','create','Tools & <More>','--no-default-ws').project
    const id=from.default_ws_id
    const show=p=>run('project','show',p.project_id)
    const moveButton=button('submit-move-ws')
    await page.goto(url+'#/ws/'+id+'/space')
    await button('open-move-ws').click()
    assert.equal(await moveButton.isDisabled(),true)
    assert.equal(await page.locator('#moveWsTarget option[value="'+from.project_id+'"]').count(),0)
    await page.selectOption('#moveWsTarget',to.project_id)
    await page.waitForSelector('[data-action="submit-move-ws"]:enabled')
    assert.equal(show(from).project.default_ws_id,id)
    assert.equal(show(to).workspaces.length,0)
    if(process.env.AFS_TEST_SCREEN_DIR) await page.screenshot({path:join(process.env.AFS_TEST_SCREEN_DIR,'move.png')})
    await page.keyboard.press('Escape')
    assert.equal(show(to).workspaces.length,0)
    await button('open-move-ws').click()
    await page.selectOption('#moveWsTarget',to.project_id)
    await moveButton.click()
    await page.waitForSelector('#moveWsTarget',{state:'detached'})
    await page.waitForSelector('#proj-children-'+to.project_id+' [data-select-ws="'+id+'"]')
    assert.ok(page.url().includes('/ws/'+id+'/space'))
    assert.equal(show(from).project.default_ws_id,null)
    assert.equal(show(to).project.default_ws_id,id)
    assert.equal(show(to).workspaces.length,1)
    await button('toggle-theme').click()
    await button('toggle-lang').click()
    await button('open-move-ws').click()
    await page.selectOption('#moveWsTarget',from.project_id)
    await page.waitForSelector('[data-action="submit-move-ws"]:enabled')
    assert.match(await page.locator('#modalDialogTitle').innerText(),/Move Workspace/)
    await page.setViewportSize({width:390,height:844})
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1),true)
    if(process.env.AFS_TEST_SCREEN_DIR)await page.screenshot({path:join(process.env.AFS_TEST_SCREEN_DIR,'move-narrow.png'),animations:'disabled'})
    await page.keyboard.press('Escape')
    assert.equal(show(to).project.default_ws_id,id)
    assert.deepEqual(errors,[])
    assert.deepEqual(writes,[])
    console.log('Workspace move preview, cancel, defaults and selection passed')
    return
  }
  if(checkDelivery){
    try {
      await checkDeliveryStates({page,url,src,b,delivery,multi,suite,button,hold,resume})
      assert.deepEqual(errors,[])
      assert.deepEqual(writes,[])
    }catch(e){
      if(process.env.AFS_TEST_SCREEN_DIR)await page.screenshot({path:join(process.env.AFS_TEST_SCREEN_DIR,'delivery-error.png')})
      if(errors.length)console.error(errors)
      throw e
    }
    return
  }
  if(checkHarness) {
    await checkDesktopHarness(page,url,alpha,beta,button,select)
    assert.deepEqual(errors,[])
    assert.deepEqual(writes,[])
    return
  }
  if(checkAssets) {
    await checkAssetLibrary(page,url)
    assert.deepEqual(errors,[])
    assert.deepEqual(writes,[])
    return
  }
  await page.goto(url+'#/ws/'+a+'/task')
  await ready()
  const [opened]=await Promise.all([
    page.waitForResponse(res=>new URL(res.url()).pathname==='/api/open'),
    page.locator('.ws-actions [data-open-action="finder"]').click()
  ])
  assert.equal(opened.status(),200,await opened.text())
  const destination=fs.realpathSync(alpha.paths.root)
  assert.deepEqual(await opened.json(),{ok:true,action:'finder',path:destination})
  for(let tries=0;tries<100 && !fs.existsSync(join(base,'finder-target'));tries++) await page.waitForTimeout(10)
  assert.equal(fs.readFileSync(join(base,'finder-target'),'utf8'),destination)
  console.log('PASS  toolbar Finder opens the selected workspace with a parent-relative home')
  await select(report.workspace.ws_id)
  await page.waitForSelector('.review-reader .md-body')
  assert.match(await page.locator('.review-reader').innerText(),/验收数据/)
  await select(multi.workspace.ws_id)
  await page.waitForSelector('.delta-lines')
  assert.equal(await page.locator('.review-repo').count(),2)
  assert.match(await page.locator('.review-files').innerText(),/模块.js/)
  assert.match(await page.locator('.review-stats').innerText(),/累计 1 个提交.*累计改动 2.*未提交 1.*尚无定稿/s)
  await page.locator('[data-review-row="1"]').click()
  await page.waitForSelector('.delta-line.added')
  assert.match(await page.locator('.delta-line.added').first().innerText(),/mode = 1/)
  await select(a)
  await ready()
  console.log('PASS  document-first preview, multi-repository changes, UTF-8 paths, committed and dirty counts')
  deny='/api/workspaces/'+b
  await select(b)
  await page.locator('#appView [data-select-ws="'+b+'"]').waitFor()
  assert.equal(await button('open-launch-agent').count(),0)
  assert.equal(await button('open-create-delivery').count(),0)
  deny=''
  hold('/api/workspaces/'+b)
  const delayedRequest=page.waitForRequest(r=>new URL(r.url()).pathname===delay)
  await page.locator('#appView [data-select-ws="'+b+'"]').click()
  await delayedRequest
  assert.equal(await button('open-launch-agent').count(),0)
  await select(a)
  await ready()
  const late=page.waitForResponse(r=>new URL(r.url()).pathname==='/api/workspaces/'+b)
  resume()
  await late
  await button('open-launch-agent').click()
  await page.waitForSelector('[data-action="submit-launch-agent"]:enabled')
  const dialog=await page.locator('[role=dialog]').innerText()
  assert.match(dialog,/Alpha/)
  assert.ok(dialog.includes(a))
  await page.waitForSelector('#la_buildCache')
  assert.equal(await page.isChecked('#la_buildCache'),false)
  assert.equal(writes.length,0)
  await button('close-modal').click()
  await page.locator('[data-select-ws="'+b+'"]').first().hover()
  await page.locator('[data-del-ws="'+b+'"]').click()
  await button('delete-ws-save-checkpoint').click()
  assert.ok((await page.locator('[role=dialog]').innerText()).includes(b))
  await button('close-modal').click()
  await page.waitForSelector('#mdw_forceAck')
  assert.equal(await page.isChecked('#mdw_forceAck'),false)
  await button('close-modal').click()
  await select(b)
  await ready()
  const tab = key => page.locator('[data-tab="'+key+'"]').click()
  await page.waitForSelector('[data-peer="'+a+'"]')
  assert.match(await page.locator('.delta-lines').innerText(), /rate = 3/)
  await page.click('[data-peer="'+a+'"]')
  await page.waitForFunction(()=>document.querySelector('.delta-lines')?.innerText.includes('rate = 2'))
  await page.selectOption('#reviewSource',delivery.delivery.delivery_id)
  await page.waitForSelector('.delta-lines')
  assert.match(await page.locator('.delta-lines').innerText(), /rate = 3/)
  assert.doesNotMatch(await page.locator('.review-files').innerText(), /report.md/)
  await page.selectOption('#reviewSource','')
  await page.waitForSelector('.delta-lines')
  assert.match(await page.locator('.review-files').innerText(), /report.md/)
  await button('open-create-delivery').click()
  const matrix=await page.locator('[role=dialog] .artifact-matrix').innerText()
  assert.match(matrix,/未发布/)
  assert.match(matrix,/v1/)
  await button('close-modal').click()
  await page.click('[data-parallel]')
  assert.equal(await page.inputValue('#mw_sourcePath'),delivery.delivery.snapshot_id)
  await button('close-modal').click()
  await tab('code')
  await page.locator('[data-code-file="player.js"]').click()
  await page.waitForFunction(()=>document.querySelector('.code-reader-body')?.innerText.includes('rate = 3'))
  const splitter=page.locator('[data-splitter]')
  const width=Number(await splitter.getAttribute('aria-valuenow'))
  await splitter.press('ArrowRight')
  assert.equal(Number(await splitter.getAttribute('aria-valuenow')),width+12)
  fs.writeFileSync(join(pb,'player.js'),'const rate = 4\n')
  await button('refresh-all').click()
  await page.waitForFunction(()=>document.querySelector('.code-reader-body')?.innerText.includes('rate = 4'))
  // Changing tabs kicks off a new workspace read. A cached diff or a
  // networkidle event from the original navigation is not its completion.
  const prior=await page.evaluateHandle(()=>state.detailResp)
  await tab('task')
  await page.waitForFunction(previous=>state.detailResp!==previous &&
    state.review?.response===state.detailResp && !state.review.fetching && !state.review.loading &&
    document.querySelector('.delta-lines')?.innerText.includes('rate = 4'),prior)
  await prior.dispose()
  assert(!requests.includes('/api/status'), 'normal navigation must not compute global storage')
  const count = requests.length
  await page.evaluate(()=>pollIdleState())
  assert.deepEqual(requests.slice(count).filter(x=>x==='/api/status'||x==='/api/workspaces/'+b),[])
  if (process.argv.includes('--idle')) {
    await page.waitForLoadState('networkidle')
    const mark=requests.length
    await page.waitForTimeout(61000)
    const calls=requests.slice(mark).filter(path=>path.startsWith('/api/'))
    const polls=calls.filter(path=>path==='/api/activity').length
    assert(polls>=3 && polls<=5,JSON.stringify(calls))
    assert.equal(calls.length,polls,JSON.stringify(calls))
    console.log('PASS  61s idle: '+polls+' lightweight refreshes, zero status or detail requests')
  }
  const freshWs=create('Another task')
  await page.evaluate(()=>pollIdleState())
  await page.waitForSelector('[data-select-ws="'+freshWs.workspace.ws_id+'"]')
  await button('toggle-theme').click()
  assert.equal(await page.getAttribute('html','data-theme'),'dark')
  await page.emulateMedia({reducedMotion:'reduce'})
  await page.setViewportSize({width:390,height:844})
  await page.locator('.inspector-toggle').click()
  await page.waitForSelector('.review-inspector.shown')
  await page.keyboard.press('Escape')
  await page.waitForSelector('.review-inspector.shown',{state:'hidden'})
  for(const view of ['code','docs','inputs','deliveries','history','space','task']){
    await tab(view)
    await page.waitForSelector('[data-tab="'+view+'"][aria-current=page]')
    await page.waitForTimeout(160)
    const overflow = await page.evaluate(()=>document.documentElement.scrollWidth-innerWidth)
    assert.equal(overflow,0,'overflow in '+view)
  }
  await page.setViewportSize({width:1280,height:850})
  await button('toggle-lang').click()
  assert.equal(await page.getAttribute('html','lang'),'en')
  await button('toggle-lang').click()
  console.log('PASS  shared-baseline comparison, version switch, draft matrix, split view, refresh, idle poll, dark and narrow layouts')
  await button('open-latest-apply').click()
  for(const mode of ['git','dir']){
    if(mode==='dir')await page.click('[data-apply-mode="dir"]')
    const input=mode==='dir'?'#ma_targetDir':'#ma_branch'
    const prefix=mode==='dir'?join(base,'review-'):'review/'
    await page.fill(input,prefix+'A')
    hold('/apply/preview')
    const request=page.waitForRequest(r=>r.url().endsWith('/apply/preview'))
    await button('apply-delivery-preview').click()
    await request
    await page.fill(input,prefix+'B')
    resume()
    await page.waitForSelector('[data-action="apply-delivery-preview"]:enabled')
    assert.equal(await page.inputValue(input),prefix+'B')
    assert.equal(await page.locator('[data-action="apply-delivery-confirm"]:enabled').count(),0)
    assert.equal(writes.length,0)
    const fresh=page.waitForResponse(r=>r.url().endsWith('/apply/preview'))
    await button('apply-delivery-preview').last().click()
    const plan=await (await fresh).json()
    assert.equal(plan.delivery_id,delivery.delivery.delivery_id)
    assert.equal(plan.target_dir||plan.target_branch,prefix+'B')
    await page.waitForSelector('[data-action="apply-delivery-confirm"]:enabled')
    if(mode==='dir'){
      const [sent]=await Promise.all([
        page.waitForRequest(r=>r.url().endsWith('/apply/confirm'),{timeout:10000}),
        button('apply-delivery-confirm').click()
      ])
      assert.equal(sent.postDataJSON().plan_id,plan.plan_id)
    }
  }
  assert.deepEqual(errors,[])
  console.log('PASS  workspace failure, out-of-order response, launch target, stale branch and directory plans, fresh confirmation')
}
main().catch(e=>{console.error(e.stack.replace(/token=[^\s]+/g,'token=…')); process.exitCode=1}).finally(async()=>{
  if(browser)await browser.close()
  if(server && server.exitCode===null){server.kill();await once(server,'exit')}
  // Sealed directories have no write bit. Only relax our own fixture.
  function releaseDirs(path){
    if(!fs.lstatSync(path).isDirectory())return
    fs.chmodSync(path,0o700)
    for(const n of fs.readdirSync(path))releaseDirs(join(path,n))
  }
  if(fs.existsSync(join(base,'home','assets')))releaseDirs(join(base,'home','assets'))
  fs.rmSync(base,{force:true,recursive:true})
})

async function checkAssetLibrary(page,url) {
  const {project:p}=run('project','create','Library')
  const {workspace:w,paths}=run('spawn','--project',p.project_id,'--name','Port')
  const a=p.default_ws_id, b=w.ws_id
  const root=join(base,'Game & Sample')
  const title='ゲーム <demo> & [Mac] · 素材'.repeat(2)
  fs.mkdirSync(root)
  fs.writeFileSync(join(root,'large.dat'),Buffer.alloc(4*1024*1024,123))
  const lib=key=>page.locator('[data-lib="'+key+'"]').first()
  const open=async id=>{
    await page.goto(url+'#/ws/'+id+'/inputs')
    await page.waitForSelector('.asset-library')
    await page.waitForSelector('[data-tab="inputs"][href*="'+id+'"]')
    await page.waitForSelector('.asset-library[aria-busy="false"]')
  }
  const click=async op=>{
    await lib(op).click()
    await page.waitForSelector('.asset-library[aria-busy="false"]')
  }
  const shot=async id=>{
    if(process.env.AFS_TEST_SCREEN_DIR)await page.screenshot({path:join(process.env.AFS_TEST_SCREEN_DIR,id+'.png')})
  }
  const fits=async()=>assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1),true)
  await open(a)
  await click('new')
  await page.fill('#libSource',root)
  await page.fill('#libName',title)
  await shot('asset-import')
  await click('import')
  await lib('unmount').waitFor()
  const list=id=>run('asset','list','--ws',id).assets
  const [asset]=list(a)
  assert.equal(asset.name,title)
  assert.equal(asset.file_count,1)
  assert.equal(list(b).length,0)
  assert.equal(await page.locator('.asset-description strong').textContent(),title)
  assert.equal(await page.locator('.asset-description demo').count(),0)
  assert.equal(asset.display_name,title)
  const alias='展示 / 日本語 & <demo> 「新しい名前」'
  const edit=page.locator('#appView [data-asset-title]')
  await click('edit-name')
  assert.equal(await edit.inputValue(),title)
  await edit.fill('未保存')
  await edit.press('Escape')
  assert.equal(list(a)[0].display_name,title)
  await click('edit-name')
  await edit.fill('  ')
  await edit.press('Enter')
  await page.waitForSelector('.asset-name-editor [role=alert]')
  await edit.fill(alias)
  assert.equal(await page.locator('.asset-name-editor [role=alert]').count(),0)
  await shot('asset-name-editor')
  await edit.press('Enter')
  await edit.waitFor({state:'detached'})
  await page.waitForSelector('.asset-library[aria-busy="false"]')
  assert.equal(list(a)[0].display_name,alias)
  assert.equal(list(a)[0].name,title)
  assert.equal(await page.locator('.asset-path code').innerText(),'inputs/'+title)
  assert.equal(await page.locator('.asset-description demo').count(),0)
  await page.reload()
  await page.waitForSelector('.asset-description strong')
  assert.equal(await page.locator('.asset-description strong').innerText(),alias)
  await click('more')
  assert.equal(await lib('remove').isDisabled(),true)
  const response=page.waitForResponse(r=>r.url().endsWith('/verify'))
  await click('verify')
  assert.equal((await (await response).json()).verified,true)
  await click('more')
  await lib('local').click()
  await page.waitForSelector('#inputsTreeList')
  assert.doesNotMatch(await page.locator('#inputsTreeList').innerText(),/large.dat/)
  await lib('shared').click()
  await open(b)
  assert.equal(await page.locator('.asset-description strong').innerText(),alias)
  assert.equal(await page.locator('.asset-path code').innerText(),title)
  await click('mount')
  assert.equal(list(b)[0].asset_id,asset.asset_id)
  assert.equal(list(a)[0].workspace_count,2)
  const file=join(paths.work,'inputs',asset.name,'large.dat')
  assert.equal(fs.statSync(file).mode & 0o222,0)
  assert.throws(()=>fs.appendFileSync(file,'oops'),/EACCES|EPERM/)
  assert.equal(fs.statSync(join(root,'large.dat')).size,asset.logical_bytes)
  await fits()
  await shot('asset-list')
  await page.locator('[data-action="toggle-theme"]').first().click()
  await shot('asset-theme')
  await page.locator('[data-action="toggle-lang"]').first().click()
  assert.match(await lib('unmount').innerText(),/Unmount/)
  await page.setViewportSize({width:390,height:810})
  await page.waitForFunction(()=>document.getElementById('sidebar').getBoundingClientRect().right<1)
  await click('edit-name')
  await fits()
  await shot('asset-name-mobile')
  await click('cancel-name')
  await click('more')
  await fits()
  await page.waitForFunction(()=>document.getElementById('sidebar').getBoundingClientRect().right<1)
  await shot('asset-mobile')
  await page.setViewportSize({width:1280,height:850})
  await page.locator('[data-action="toggle-lang"]').first().click()
  const snap=run('checkpoint','--ws',b,'-m','With shared assets')
  assert.deepEqual(snap.asset_ids,[asset.asset_id])
  await click('unmount')
  await lib('mount').waitFor()
  assert.equal(fs.existsSync(file),false)
  assert.equal(list(a)[0].snapshot_count,1)
  assert.equal(list(b).length,0)
  await page.locator('[data-tab="history"]').click()
  await page.waitForSelector('.tl-row')
  assert.match(await page.locator('.tl-row').first().innerText(),/1 份共享素材/)
  assert.ok((await page.locator('.tl-row [title]').evaluateAll(els=>els.map(el=>el.title))).includes(alias))
  await open(a)
  await click('unmount')
  assert.equal(list(a).length,0)
  await click('more')
  assert.equal(await lib('remove').isDisabled(),true)
  const config=page.locator('[data-project-config="'+p.project_id+'"]')
  await config.click()
  await page.locator('#modalRoot [data-lib="manage"]').click()
  const modal=key=>page.locator('#modalRoot [data-lib="'+key+'"]').first()
  await modal('edit-name').click()
  const modalEdit=page.locator('#modalRoot [data-asset-title]')
  assert.equal(await modalEdit.inputValue(),alias)
  await modal('reset-name').click()
  assert.equal(await modalEdit.inputValue(),title)
  await modal('save-name').click()
  await modalEdit.waitFor({state:'detached'})
  await page.waitForSelector('#modalRoot .asset-library[aria-busy="false"]')
  assert.equal(run('asset','list','--project',p.project_id).assets[0].display_name,title)
  assert.equal(run('asset','list','--project',p.project_id).assets[0].snapshot_count,1)
  await modal('new').click()
  await page.fill('#modalRoot #libSource',join(root,'large.dat'))
  await modal('import').click()
  await page.waitForSelector('#modalRoot .asset-library[aria-busy="false"]')
  const row=page.locator('#modalRoot .asset-list li').filter({hasText:'large.dat'})
  await row.locator('[data-lib="more"]').click()
  await row.locator('[data-lib="remove"]').click()
  await row.locator('[data-lib="delete"]').click()
  await row.waitFor({state:'detached'})
  assert.equal(run('asset','list','--project',p.project_id).count,1)
  assert.equal(fs.statSync(join(root,'large.dat')).size,asset.logical_bytes)
  console.log('PASS  library import, display name edit/reset, mount identity, history, read-only file, detach, project settings, delete, themes, English and narrow screen')
}

async function checkDesktopHarness(page,url,alpha,beta,button,select) {
  // Exercise the authenticated launch API with the OS handoff mocked. Never
  // modify the developer's clipboard or require the desktop app to be installed.
  let installed=true
  const launched=[]
  const pathFor=id=>'/api/workspaces/'+id+'/launch-agent'
  const harness=page.locator('#la_agent_deepseek')
  const submit=button('submit-launch-agent')
  const appPath=page.locator('#la_work_dir')
  const root=page.locator('[role=dialog]')
  const open=async()=>{
    await button('open-launch-agent').click()
    await harness.click()
    await appPath.waitFor()
    assert.equal(await harness.getAttribute('aria-pressed'),'true')
    assert.equal(await page.locator('#la_mode_cli, #la_sess_new, #la_isolatedHome').count(),0)
    assert.equal(await root.evaluate(e=>e.scrollWidth<=e.clientWidth+1),true)
  }
  const shot=async name=>{
    if(process.env.AFS_TEST_SCREEN_DIR)await page.screenshot({path:join(process.env.AFS_TEST_SCREEN_DIR,name+'.png'),animations:'disabled'})
  }
  await page.addInitScript(()=>{
    window.copied=[]
    Object.defineProperty(navigator,'clipboard',{value:{
      writeText:async value=>{
        if(window.blockCopy) throw new Error('test denied')
        window.copied.push(value)
      }
    }})
    document.execCommand=()=>false
  })
  await page.route('**/api/agents',async r=>{
    const response=await r.fetch()
    const data=await response.json()
    const d=data.agents.find(a=>a.id==='deepseek')
    d.desktop_app_installed=installed
    d.desktop_version=installed?'0.3.0-rc.5':null
    const codex=data.agents.find(a=>a.id==='codex')
    codex.desktop_app_installed=true
    await r.fulfill({response,json:data})
  })
  page.on('request',r=>{
    if(r.url().endsWith('/launch-agent'))launched.push([new URL(r.url()).pathname,r.postDataJSON()])
  })
  await page.goto(url+'#/ws/'+alpha.workspace.ws_id+'/task')
  await open()
  assert.match(await root.innerText(),/DeepSeek Harness/)
  assert.match(await submit.innerText(),/复制目录/)
  assert.equal(await appPath.inputValue(),alpha.paths.work)
  assert.equal(await root.locator('[data-launch-agent]').count(),4)
  await shot('harness-light')
  await page.locator('#la_agent_codex').click()
  await page.waitForSelector('#la_mode_desktop')
  await harness.click()
  const launch=async task=>{
    const endpoint=pathFor(task.workspace.ws_id)
    const response=page.waitForResponse(r=>new URL(r.url()).pathname===endpoint)
    await submit.click()
    const result=await (await response).json()
    assert.equal(result.mocked,true)
    assert.equal(result.work_dir,task.paths.work)
    assert.equal(result.deeplink,'dsh://open')
    assert.equal(result.cwd_deeplink_supported,false)
    assert.equal(launched.at(-1)[0],endpoint)
    assert.deepEqual(launched.at(-1)[1],{
      agent:'deepseek',mode:'desktop',binary_path:null,session_action:'new',
      session_id:null,build_cache:false,isolated_home:false
    })
  }
  await launch(alpha)
  await root.waitFor({state:'hidden'})
  assert.deepEqual(await page.evaluate(()=>window.copied),[alpha.paths.work])
  await page.locator('.toast-close').first().click()
  await select(beta.workspace.ws_id)
  await page.waitForSelector('[data-tab="task"][href*="'+beta.workspace.ws_id+'"]')
  await button('toggle-theme').click()
  await button('toggle-lang').click()
  await open()
  assert.equal(await appPath.inputValue(),beta.paths.work)
  assert.match(await submit.innerText(),/Copy Path/)
  await shot('harness-dark')
  await page.setViewportSize({width:390,height:810})
  await page.waitForFunction(()=>document.getElementById('sidebar').getBoundingClientRect().right<1)
  await page.evaluate(()=>{window.blockCopy=true})
  await launch(beta)
  await root.locator('.harness-launch [role=alert]').waitFor()
  assert.equal(await appPath.inputValue(),beta.paths.work)
  assert.deepEqual(await page.evaluate(()=>window.copied),[alpha.paths.work])
  assert.equal(await root.evaluate(e=>e.scrollWidth<=e.clientWidth+1),true)
  assert.equal(await page.locator('#toastRoot .toast').count(),0)
  await shot('harness-copy-fallback')
  await button('close-modal').click()
  installed=false
  await open()
  assert.equal(await submit.isDisabled(),true)
  await shot('harness-unavailable')
  installed=true
  await button('retry-launch-agent-load').click()
  await page.waitForSelector('[data-action="submit-launch-agent"]:enabled')
  assert.equal(await harness.getAttribute('aria-pressed'),'true')
  assert.equal(await appPath.inputValue(),beta.paths.work)
  assert.equal(launched.length,2)
  console.log('PASS  DeepSeek Harness desktop selection, exact work path, two workspaces, clipboard denial, unavailable and retry, Chinese/English, dark/light and narrow layouts')
}

async function checkDeliveryStates({page,url,src,b,delivery,multi,suite,button,hold,resume}){
  const primary=delivery.delivery.delivery_id
  const apply='[data-apply-delivery="'+primary+'"]'
  const receipt='#appView .ds-receipt'
  const shown=(stage)=>page.waitForSelector(receipt+'[data-stage="'+stage+'"]')
  const shot=async (name)=>{
    const folder=process.env.AFS_TEST_SCREEN_DIR
    if(folder)await page.screenshot({path:join(folder,name+'.png'),animations:'disabled'})
  }
  const click=key=>button(key).click()
  const modal=page.locator('#modalRoot [role=dialog]')
  const main=()=>page.locator('#appView .ds-receipt [data-main]')
  const check=async()=>{
    await click('apply-delivery-preview')
    await page.waitForSelector('[data-action="apply-delivery-confirm"]:enabled')
  }
  const commit=async()=>{
    await click('apply-delivery-confirm')
    await modal.locator('[data-receipt-detail]').waitFor()
  }
  const draft=join(run('status','--ws',b).paths.work,'artifacts','report.md')
  fs.writeFileSync(draft,'Third draft')
  const another=run('delivery','create','--ws',b,'--title','1.7.0 · 设计调整').delivery.delivery_id
  fs.writeFileSync(draft,'Fourth draft')
  const pending=run('delivery','create','--ws',b,'--title','1.8.0 · 导出图标').delivery.delivery_id
  const tryPath=join(base,'review draft')
  run('apply','--delivery',pending,'--target',tryPath,'--dry-run')
  await page.goto(url+'#/ws/'+b+'/deliveries')
  await shown('planned')
  assert.ok(!fs.existsSync(tryPath))
  assert.equal(await page.locator('[data-select-delivery="'+another+'"] [data-stage="frozen"]').count(),1)
  // A slow detail must neither suppress nor replace a new selection.
  hold('/api/deliveries/'+another)
  const older=page.waitForRequest(r=>r.url().endsWith('/api/deliveries/'+another))
  await page.click('[data-select-delivery="'+another+'"]')
  await older
  await page.click('[data-select-delivery="'+primary+'"]')
  await page.waitForSelector(apply)
  resume()
  await shown('frozen')
  await shot('delivery-1-frozen')
  const branch='release/1.6.0'
  await page.click(apply)
  await page.fill('#ma_branch',branch)
  await check()
  await shown('planned')
  assert.match(await modal.innerText(),/已预检.*待确认/)
  await click('close-modal')
  assert.equal(git(src,'branch','--list',branch),'')
  assert.match(await page.locator(receipt).innerText(),/尚未写入目标/)
  assert.equal(await main().count(),0)
  await shot('delivery-2-planned')
  await page.reload()
  await shown('planned')
  await page.click('[data-select-delivery="'+primary+'"]')
  await page.waitForSelector(apply)
  await page.click(apply)
  assert.equal(await page.inputValue('#ma_branch'),branch)
  assert.equal(await page.locator('[data-action="apply-delivery-confirm"]:enabled').count(),0)
  await check()
  await commit()
  assert.match(await modal.innerText(),/已交付/)
  assert.match(await modal.innerText(),/未合入 main/)
  assert.equal(git(src,'rev-parse','main'),delivery.repos[0].base_commit)
  assert.equal(git(src,'rev-parse',branch),delivery.repos[0].candidate_commit)
  await shot('delivery-3-confirm')
  await modal.locator('[data-receipt-detail]').click()
  await shown('applied')
  assert.equal(await page.locator('[data-revoke-delivery]').count(),0)
  assert.equal(await main().first().getAttribute('data-main'),'not_merged')
  assert.equal(await page.locator('.ds-branch code').first().textContent(),branch)
  assert.equal(await page.locator(receipt+' .ds-location code').first().getAttribute('title'),src)
  assert.equal(await page.locator('[data-select-delivery] [data-stage]').count(),3)
  await shot('delivery-4-applied')
  await page.locator('[data-tab="history"]').click()
  await page.click('.ds-history-link[data-view-delivery="'+primary+'"]')
  await shown('applied')
  assert.equal(await page.locator('.ds-version.active [data-main="not_merged"]').count(),1)
  assert.equal(await page.locator('.ds-version.active').getAttribute('data-select-delivery'),primary)
  await page.locator('[data-tab="task"]').click()
  await page.selectOption('#reviewSource',primary)
  await shown('applied')
  await page.waitForSelector('.review-inspector [data-main="not_merged"]')
  await shot('delivery-5-overview')
  // The current main can change outside AFS. No AFS merge operation is used.
  git(src,'merge','--no-ff','-qm','reviewed',branch)
  git(src,'branch','-d',branch)
  await page.evaluate(()=>window.dispatchEvent(new Event('focus')))
  await page.waitForSelector('.review-inspector [data-main="merged"]')
  const reread=page.waitForResponse(r=>new URL(r.url()).pathname==='/api/deliveries/'+primary)
  await page.locator('.review-inspector [data-refresh-delivery]').click()
  assert.equal((await reread).status(),200)
  assert.match(await page.locator(receipt).innerText(),/审阅分支现已不存在/)
  await click('open-latest-apply')
  await page.waitForSelector(apply)
  await page.waitForSelector(receipt+' [data-main="merged"]')
  await click('toggle-theme')
  await shot('delivery-6-merged')
  await page.click(apply)
  await page.click('[data-apply-mode="dir"]')
  const target=join(base,'records & 发布文件')
  await page.fill('#ma_targetDir',target)
  await check()
  await page.waitForSelector('#appView .ds-receipt[data-stage="applied"] .ds-attempt')
  assert.equal(await main().first().getAttribute('data-main'),'merged')
  await commit()
  // Finder-style presentation may abbreviate a home. Verify disk identity separately.
  const parts=target.split('/')
  const displayed=parts[1]==='Users' ? ['~', ...parts.slice(3)].join('/') : target
  assert.ok((await modal.innerText()).includes(displayed))
  assert.equal(fs.realpathSync(target),target)
  assert.equal(fs.existsSync(join(src,'records & 发布文件','report.md')),false)
  assert.equal(await modal.locator('[data-main]').count(),0)
  assert.equal(fs.readFileSync(join(target,'report.md'),'utf8'),'Version one')
  await click('close-modal')
  await page.waitForSelector(receipt+' .ds-target[data-mode=directory]')
  assert.equal(await page.locator(receipt+' .ds-target').count(),2)
  assert.equal(await main().count(),1)
  await click('toggle-lang')
  await shot('delivery-7-directory')
  assert.match(await page.locator(receipt).innerText(),/Merged into main/)
  await page.setViewportSize({width:390,height:844})
  await page.waitForFunction(()=>document.getElementById('sidebar').getBoundingClientRect().right<1)
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1),true)
  const active=await page.locator('.ds-version.active').boundingBox()
  assert.ok(active.x>=0 && active.x+active.width<=391)
  await shot('delivery-8-mobile')
  await page.setViewportSize({width:1280,height:850})
  await click('toggle-lang')
  // A failed confirmation and a conflicting preview are never deliveries.
  await page.click('[data-select-delivery="'+another+'"]')
  await page.waitForSelector('[data-apply-delivery="'+another+'"]')
  await page.click('[data-apply-delivery="'+another+'"]')
  const conflict='invalidated-review'
  await page.fill('#ma_branch',conflict)
  await check()
  git(src,'branch',conflict,'main')
  await click('apply-delivery-confirm')
  await modal.getByRole('alert').waitFor()
  assert.match(await modal.getByRole('alert').innerText(),/目标位置的状态已发生变化/)
  assert.equal(await modal.locator('[data-action="apply-delivery-confirm"]:enabled').count(),0)
  await click('close-modal')
  await page.waitForSelector(receipt+' .ds-caution')
  assert.match(await page.locator(receipt).innerText(),/交付失败/)
  assert.equal(await page.locator(receipt).getAttribute('data-stage'),'frozen')
  await page.click('[data-apply-delivery="'+another+'"]')
  await page.fill('#ma_branch',conflict)
  await page.locator('[data-action="apply-delivery-preview"]').last().click()
  await modal.locator('[data-action="apply-delivery-confirm"]:disabled').waitFor()
  await click('close-modal')
  assert.equal(await page.locator(receipt).getAttribute('data-stage'),'frozen')
  const mid=multi.workspace.ws_id
  const batch=run('delivery','create','--ws',mid,'--title','多仓验收').delivery.delivery_id
  const planned=run('apply','--delivery',batch,'--branch','review/batch','--dry-run')
  run('apply','--delivery',batch,'--confirm',planned.plan_id)
  git(join(suite,'audio'),'merge','--ff-only','review/batch')
  await page.goto(url+'#/ws/'+mid+'/deliveries')
  await page.waitForSelector('[data-apply-delivery="'+batch+'"]')
  assert.equal(await main().count(),2)
  for(const status of ['merged','not_merged'])assert.equal(await page.locator(receipt+' [data-main="'+status+'"]').count(),1)
  assert.match(await page.locator('.ds-version.active').innerText(),/部分已合入 main/)
  await shot('delivery-9-multi')
  console.log('PASS  delivery lifecycle, latest actual targets, durable preflight, refresh after external merge, deleted branch, version races, folder export, multiple repositories, themes/languages and narrow layout')
}

// A project repo can have a clean index and a large historical change set.
// Use an isolated main, including a merge that happens outside the workbench.
async function checkRepositoryScopes({page,url,button}) {
  const source=join(base,'status-sample'), origin=join(source,'repos','demo')
  fs.mkdirSync(origin,{recursive:true})
  git(origin,'init','-qb','main')
  const write=(dir,i,body)=>fs.writeFileSync(join(dir,'file-'+String(i).padStart(3,'0')+'.txt'),body+'\n')
  for(let i=0;i<96;i++)write(origin,i,'base '+i)
  git(origin,'add','-A');git(origin,'commit','-qm','Initial')
  const w=run('spawn','--from',source,'--name','Example · main')
  const id=w.workspace.ws_id,repo=join(w.paths.work,'repos/demo')
  for(let i=0;i<32;i++)write(repo,i,'frozen '+i)
  for(let i=96;i<215;i++)write(repo,i,'added '+i)
  git(repo,'add','-A');git(repo,'commit','-qm','Release')
  const did=run('delivery','create','--ws',id,'--title','Release').delivery.delivery_id
  const plan=run('apply','--delivery',did,'--dry-run','--branch','review/work')
  run('apply','--delivery',did,'--confirm',plan.plan_id)
  const shot=async name=>{
    if(process.env.AFS_TEST_SCREEN_DIR)await page.screenshot({path:join(process.env.AFS_TEST_SCREEN_DIR,name+'.png'),animations:'disabled'})
  }
  const tab=name=>page.locator('[data-tab="'+name+'"]').click()
  const status=page.locator('[data-repo-status="repos/demo"]')
  const filter=name=>page.locator('[data-code-filter="'+name+'"]')
  const label=async(name,n)=>assert.match(await filter(name).innerText(),new RegExp('\\b'+n+'$'))
  await page.goto(url+'#/ws/'+id+'/space')
  await status.waitFor()
  assert.match(await status.innerText(),/未合入 main/)
  git(origin,'merge','--ff-only','review/work')
  git(origin,'branch','-d','review/work')
  await page.evaluate(()=>window.dispatchEvent(new Event('focus')))
  await status.locator('.merged').waitFor()
  assert.match(await status.innerText(),/已合入 main.*累计 1 个提交 · 151 个文件.*未提交 0.*定稿后 0/s)
  assert.equal(await status.locator('.pill-amber,.pending').count(),0)
  await shot('settings-merged')
  await tab('code')
  await page.waitForSelector('#codeTreeList [data-code-file]')
  await label('all',215);await label('changed',151);await label('uncommitted',0);await label('since_delivery',0)
  await filter('since_delivery').click()
  await page.waitForSelector('.code-empty')
  assert.match(await page.locator('.code-empty').innerText(),/定稿后没有新改动/)
  await shot('code-merged')
  await filter('changed').click()
  await page.waitForSelector('.code-reader .dual-diff')
  assert.match(await page.locator('.dual-diff-head').innerText(),/初始基线/)
  assert.equal(await page.locator('#codeTreeList [data-code-file]').count(),151)
  // Revert one file to its initial version, then edit another after committing.
  write(repo,0,'base 0')
  git(repo,'commit','-qam','Revert one')
  write(repo,1,'draft')
  git(repo,'add','file-001.txt')
  run('checkpoint','--ws',id,'-m','A later checkpoint with a very long message '+('longtext'.repeat(20)))
  await page.evaluate(()=>window.dispatchEvent(new Event('focus')))
  await page.waitForFunction(()=>document.querySelector('[data-code-filter="since_delivery"]')?.innerText.trim().endsWith('2'))
  await label('uncommitted',1)
  await filter('uncommitted').click()
  await page.waitForSelector('.dual-diff-head')
  assert.equal(await page.locator('#codeTreeList [data-code-file]').count(),1)
  assert.match(await page.locator('.dual-diff-head').innerText(),/HEAD/)
  assert.match(await page.locator('.dual-diff').innerText(),/frozen 1.*draft/s)
  await filter('since_delivery').click()
  await page.waitForSelector('.dual-diff-head')
  await label('changed',150)
  assert.equal(await page.locator('#codeTreeList [aria-selected=true]').getAttribute('data-code-file'),'demo/file-001.txt')
  assert.equal(await page.locator('#codeTreeList [data-code-file]').count(),2)
  await page.locator('[data-code-file="demo/file-000.txt"]').click()
  await page.waitForSelector('.dual-diff-head')
  assert.match(await page.locator('.dual-diff-head').innerText(),/最近定稿/)
  assert.match(await page.locator('.dual-diff').innerText(),/frozen 0.*base 0/s)
  await shot('code-after')
  await page.selectOption('#codeSourceSelect','delivery:'+did)
  await page.waitForSelector('#codeTreeList [data-code-file]')
  assert.equal(await filter('since_delivery').count(),0)
  assert.equal(await filter('uncommitted').count(),0)
  await label('changed',151)
  await tab('space')
  await status.locator('.pending').waitFor()
  assert.match(await status.innerText(),/定稿后有新改动.*未提交 1.*定稿后 2/s)
  await tab('history')
  await page.locator('[data-diff-snap]').first().click()
  await page.waitForSelector('.tl-row.active-diff')
  for(const lang of ['zh-CN','en']) {
    if(lang==='en') {
      await page.setViewportSize({width:1280,height:850})
      await button('toggle-lang').click()
      await button('toggle-theme').click()
      assert.equal(await page.getAttribute('html','lang'),'en')
      assert.equal(await page.getAttribute('html','data-theme'),'dark')
    }
    for(const width of [1440,1120,1024,768,430,360]) {
      await page.setViewportSize({width,height:800})
      await page.evaluate(()=>document.fonts.ready)
      const geometry=await page.locator('.tl-row').evaluateAll(rows=>rows.map(row=>{
        const r=row.getBoundingClientRect(), buttons=Array.from(row.querySelectorAll('.tl-actions button'))
        return buttons.length===2&&buttons.every(t=>{const b=t.getBoundingClientRect()
          return b.width>0&&b.left>=r.left-1&&b.right<=r.right+1&&b.bottom<=r.bottom+1&&t.scrollWidth<=t.clientWidth+1})
      }))
      assert(geometry.length>=2&&geometry.every(Boolean),'History overflow '+lang+' '+width)
      if([1440,430].includes(width))await shot('history-'+lang+'-'+width)
    }
  }
  await tab('code')
  await page.selectOption('#codeSourceSelect','live')
  await filter('since_delivery').click()
  await page.waitForSelector('.dual-diff-head')
  await shot('code-narrow')
  assert.match(await page.locator('.dual-diff-head').innerText(),/Latest freeze/)
  assert(await page.locator('.live-code-tools').evaluate(el=>el.scrollWidth<=el.clientWidth+1))
  console.log('PASS  151 cumulative paths, external merge, dirty and post-freeze hunks, frozen reader and responsive history')
}
