// Record a real interaction with the DeskNamer rename panel via CDP screencast.
// Usage: node record.js <panel-url> <out-dir>
const puppeteer = require('puppeteer');
const fs = require('fs');
const path = require('path');

const URL = process.argv[2] || 'http://127.0.0.1:8765/';
const OUT = process.argv[3] || '/tmp/frames';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  fs.rmSync(OUT, { recursive: true, force: true });
  fs.mkdirSync(OUT, { recursive: true });

  const browser = await puppeteer.launch({
    headless: true,
    args: ['--no-sandbox', '--disable-dev-shm-usage', '--disable-gpu', '--hide-scrollbars'],
  });
  const page = await browser.newPage();
  await page.setViewport({ width: 960, height: 780, deviceScaleFactor: 2 });
  await page.goto(URL, { waitUntil: 'networkidle0', timeout: 15000 });
  await page.waitForSelector('input.name', { timeout: 10000 });

  // --- start screencast ----------------------------------------------------
  const client = await page.target().createCDPSession();
  const frames = [];
  client.on('Page.screencastFrame', async (frame) => {
    frames.push({ data: frame.data, ts: Date.now() });
    try {
      await client.send('Page.screencastFrameAck', { sessionId: frame.sessionId });
    } catch (e) {}
  });
  await client.send('Page.startScreencast', { format: 'png', everyNthFrame: 1 });

  // Let the initial paint settle.
  await sleep(900);

  const typeInto = async (rowSel, text, delay = 75) => {
    let handle = null;
    for (let attempt = 0; attempt < 4; attempt++) {
      handle = await page.$(rowSel);
      if (!handle) throw new Error('no input for ' + rowSel);
      try {
        await handle.click();
        break;
      } catch (e) {
        // panel poll re-rendered the row; re-query
        await sleep(250);
        handle = null;
      }
    }
    if (!handle) throw new Error('could not attach to ' + rowSel);
    await sleep(150);
    // select-all then type (works whether or not the field has content)
    await page.keyboard.down('Control');
    await page.keyboard.press('a');
    await page.keyboard.up('Control');
    await sleep(120);
    await handle.type(text, { delay });
    await sleep(400); // debounce + POST + re-render
  };

  const clickEmoji = async (gridChar) => {
    await page.evaluate((ch) => {
      const btns = [...document.querySelectorAll('#emoji-grid button')];
      const b = btns.find((x) => x.textContent.trim() === ch);
      if (b) b.click();
    }, gridChar);
    await sleep(500); // POST + re-render
  };

  const clickGo = async (rowIndex) => {
    await page.evaluate((idx) => {
      const btns = [...document.querySelectorAll('.go-btn')];
      if (btns[idx]) btns[idx].click();
    }, rowIndex);
    await sleep(700); // switch + poll refresh
  };

  // --- the demo script ------------------------------------------------------
  // 1. Name desktop 1 "Client work" + emoji
  await typeInto('tr:nth-child(1) input.name', 'Client work');
  await page.click('tr:nth-child(1) .emoji-btn');
  await sleep(400);
  await clickEmoji('🗂️');
  await sleep(600);

  // 2. Name desktop 2 "Coding" + emoji
  await typeInto('tr:nth-child(2) input.name', 'Coding');
  await page.click('tr:nth-child(2) .emoji-btn');
  await sleep(400);
  await clickEmoji('💻');
  await sleep(600);

  // 3. Switch to desktop 2 (menu bar preview follows)
  //    after re-render the go buttons shift; find by row text instead.
  await page.evaluate(() => {
    const rows = [...document.querySelectorAll('tr')];
    for (const r of rows) {
      const inp = r.querySelector('input.name');
      if (inp && inp.value === 'Coding') {
        const go = r.querySelector('.go-btn');
        if (go) { go.click(); return; }
      }
    }
  });
  await sleep(900);

  // 4. Name a Studio Display desktop "Research" + emoji, then switch to it
  await typeInto('tr:nth-child(6) input.name', 'Research');
  await page.click('tr:nth-child(6) .emoji-btn');
  await sleep(400);
  await clickEmoji('🔬');
  await sleep(500);
  await page.evaluate(() => {
    const rows = [...document.querySelectorAll('tr')];
    for (const r of rows) {
      const inp = r.querySelector('input.name');
      if (inp && inp.value === 'Research') {
        const go = r.querySelector('.go-btn');
        if (go) { go.click(); return; }
      }
    }
  });
  await sleep(1100);

  // 5. Final settle
  await sleep(700);

  // --- static screenshot (hero image) ---------------------------------------
  await page.screenshot({ path: path.join(OUT, 'panel.png') });

  // --- stop + save frames ----------------------------------------------------
  await client.send('Page.stopScreencast');
  await sleep(300);
  frames.forEach((f, i) => {
    fs.writeFileSync(path.join(OUT, `f${String(i).padStart(5, '0')}.png`), Buffer.from(f.data, 'base64'));
  });
  fs.writeFileSync(path.join(OUT, 'timestamps.json'), JSON.stringify(frames.map((f) => f.ts)));
  console.log(`recorded ${frames.length} frames -> ${OUT}`);

  await browser.close();
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
