// Xvfb only. Each editor runs in a separate top-level test window.
const {app, BrowserWindow, clipboard} = require('electron')
const run = require('util').promisify(require('child_process').execFile)
const assert = require('node:assert/strict')
const wait = ms => new Promise(resolve => setTimeout(resolve, ms))

async function editor() {
    const win = new BrowserWindow({show: true})
    await win.loadURL('data:text/html,<div contenteditable="true" id="edit"></div>')
    const id = String(win.getNativeWindowHandle().readUInt32LE())
    await run('xdotool', ['windowfocus', id])
    await win.webContents.executeJavaScript('edit.focus()')
    await wait(500)
    return win
}

app.disableHardwareAcceleration()
app.whenReady().then(async () => {
    assert.ok(process.env.STT_TEST_BUS)
    const first = await editor()
    clipboard.write({text: 'keep', html: '<b>keep</b>'})
    const html = clipboard.readHTML()
    await run('/usr/bin/python', ['fcitx5/send.py', 'send'])
    await wait(250)
    const text = await first.webContents.executeJavaScript('edit.innerText')
    assert.equal(text, '오늘 도커 컴포즈로 실행. Codex STT 123!')
    const second = await editor()
    await run('/usr/bin/python', ['fcitx5/send.py', 'stale'])
    await wait(250)
    assert.equal(await second.webContents.executeJavaScript('edit.innerText'), '')
    assert.equal(clipboard.readHTML(), html)
    assert.equal(clipboard.readText(), 'keep')
    console.log('PASS Korean commit, stale focus rejection, HTML and text preserved')
    app.exit(0)
}).catch(error => { console.error(error); app.exit(1) })
