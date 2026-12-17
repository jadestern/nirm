import { Plugin } from "@opencode/plugin"
import { createConnection } from "node:net"

export default Plugin.define({
  id: "nirm-shadow",
  async setup(ctx) {
    await ctx.session.hook("prompt", (event) => {
      const dir = process.env.XDG_RUNTIME_DIR
      const text = event.prompt.text
      if (!dir || !text || text.length > 2000) return
      // Never wait for the tray or modify the prompt.
      const socket = createConnection(`${dir}/nirm-shadow.sock`)
      socket.on("error", () => socket.destroy())
      socket.setTimeout(500, () => socket.destroy())
      socket.once("data", ready => {
        if (ready.toString() === "?") socket.write(JSON.stringify(text) + "\n")
        else socket.destroy()
      })
    })
  },
})
