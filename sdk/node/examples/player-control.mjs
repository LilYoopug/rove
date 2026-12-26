// Every input helper on one client: keys, WASD, jumping, walking to a point,
// turning, and clicking a GUI button by its path and by its position.
//
//   ROVE_API_KEY=rove_... node examples/player-control.mjs --client 3
//   ROVE_API_KEY=rove_... node examples/player-control.mjs --place 1818 --account Main   (launches one, stops it after)
import { Rove } from "rove-sdk";

const args = Object.fromEntries(
  process.argv.slice(2).reduce((acc, a, i, all) => (a.startsWith("--") ? [...acc, [a.slice(2), all[i + 1]]] : acc), []),
);
const rove = new Rove({ userAgent: "player-control-example/1.0" });
const show = (name, value) => console.log(name.padEnd(14), JSON.stringify(value));

let bot;
let launched = false;
if (args.client) bot = rove.client(Number(args.client));
else if (args.place && args.account) {
  [bot] = await rove.clients.launchAndWait({ placeId: Number(args.place), account: args.account });
  launched = true;
} else {
  console.error("usage: player-control.mjs --client <id> | --place <id> --account <name>");
  process.exit(2);
}

try {
  const me = await bot.waitForCharacter();
  show("character", { at: me.position.map(Math.round), state: me.state, walk_speed: me.walk_speed, authority: me.authority_mode });
  await new Promise((r) => setTimeout(r, 2000)); // the controls settle in after spawning

  show("pressKey E", await bot.pressKey("e"));
  const walk = await bot.move("forward", 1500);
  show("move W 1.5 s", { distance: walk.distance.toFixed(1), pulled_back: walk.pulled_back });
  show("jump", await bot.jump());
  show("turn 90", await bot.turn(90));
  show("strafe right", (await bot.move("right", 800)).distance.toFixed(1));

  const p = (await bot.waitForCharacter()).position;
  const goal = [p[0] + 10, p[1], p[2]];
  const w = await bot.walkTo(goal, { timeout: 10_000 });
  show("walkTo +10 x", { arrived: w.arrived, left: w.distance.toFixed(1), seconds: w.seconds.toFixed(1), pulled_back: w.pulled_back });
  show("lookAt start", await bot.lookAt(p));

  // A button of our own, to click by path and by position.
  await bot.eval(`
    local pg = game.Players.LocalPlayer:WaitForChild("PlayerGui")
    local sg = Instance.new("ScreenGui") sg.Name = "ExampleGui" sg.ResetOnSpawn = false sg.Parent = pg
    local b = Instance.new("TextButton") b.Name = "Hello" b.Text = "Hello" b.Size = UDim2.fromOffset(200, 80) b.Position = UDim2.fromOffset(100, 100) b.Parent = sg
    _G.exampleClicks = 0
    b.Activated:Connect(function() _G.exampleClicks += 1 end)`);
  const click = await bot.clickGui("PlayerGui.ExampleGui.Hello");
  show("clickGui", { gui: click.gui, x: click.x, y: click.y });
  await bot.clickAt(click.x, click.y);
  await bot.tap(click.x, click.y);
  const [clicks] = await bot.eval("game.Players.LocalPlayer.PlayerGui.ExampleGui:Destroy() return _G.exampleClicks");
  show("button saw", `${clicks} clicks`);
} finally {
  await bot.releaseAllKeys().catch(() => {});
  if (launched) {
    await bot.stop();
    console.log("stopped client", bot.id);
  }
}
