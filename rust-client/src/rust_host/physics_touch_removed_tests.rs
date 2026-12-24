//! Touched never names a part that has left the world.
use super::*;

fn scenario(remove: &str) -> String {
    let (lua, ctx, sched) = tests::setup_world(vec![]);
    lua.load(format!(r#"
        local RS = game:GetService("RunService")
        s = Instance.new("Part"); s.Name = "S"; s.Anchored = true; s.CanCollide = false
        s.Size = Vector3.new(6,1,6); s.CFrame = CFrame.new(0, 5, 0); s.Parent = workspace
        f = Instance.new("Part"); f.Name = "F"; f.Size = Vector3.new(1,1,1)
        f.CFrame = CFrame.new(0, 12, 0); f.Parent = workspace; f.AssemblyLinearVelocity = Vector3.new(0, -1, 0)
        hits = {{}}
        f.Touched:Connect(function(h) hits[#hits+1] = h.Name .. ":" .. tostring(h.Parent) end)
        s.Touched:Connect(function(h) hits[#hits+1] = "s<-" .. h.Name .. ":" .. tostring(s.Parent) end)
        removed = false
        RS.Heartbeat:Connect(function()
            if not removed and f.Position.Y < 6.6 then
                removed = true
                {remove}
            end
        end)
    "#)).exec().unwrap();
    tests::pump_frames(&lua, &ctx, &sched, 90, 1. / 60.);
    lua.load(r#"return ("removed=%s y=%.2f hits=%s"):format(tostring(removed), f.Position.Y, table.concat(hits, ","))"#)
        .eval::<String>().unwrap()
}

#[test]
fn a_part_removed_before_contact_is_never_touched() {
    // Taken out of the world (to nil, to a service, or destroyed) the frame
    // before the falling part would reach it: only the floor is touched.
    for remove in ["s.Parent = nil", "s.Parent = game:GetService('ReplicatedStorage')", "s:Destroy()"] {
        assert_eq!(scenario(remove), "removed=true y=0.50 hits=Baseplate:Workspace", "{remove}");
    }
    // Left in place, both parts see the touch before the floor is reached.
    assert_eq!(
        scenario("-- keep"),
        "removed=true y=0.50 hits=s<-F:Workspace,S:Workspace,Baseplate:Workspace"
    );
}
