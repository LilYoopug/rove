use super::*;
use crate::rust_host::world::World;
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

fn test_lua() -> (Lua, WorldRef) {
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(&json!({"version":1,"sequence":0,"nodes": []}), None).unwrap(),
    ));
    super::super::integrity::install(&lua).unwrap();
    install(&lua, &world).unwrap();
    (lua, world)
}

#[test]
fn session_environments_keep_identity_and_are_isolated() {
    let (lua, _) = test_lua();
    lua.load("shared.answer = 42; getgenv().local_value = 9")
        .exec()
        .unwrap();
    assert_eq!(lua.load("shared.answer").eval::<i64>().unwrap(), 42);
    assert_eq!(lua.load("getgenv().local_value").eval::<i64>().unwrap(), 9);
}

#[test]
fn loadstring_compiles_and_returns_lua_error_pair_on_bad_source() {
    let (lua, _) = test_lua();
    assert_eq!(
        lua.load("local f = assert(loadstring('return 19')); return f()")
            .eval::<i64>()
            .unwrap(),
        19
    );
    let (is_nil, has_error): (bool, bool) = lua
        .load("local f,e=loadstring('local ='); return f==nil, type(e)=='string'")
        .eval()
        .unwrap();
    assert!(is_nil && has_error);
}

#[test]
fn workspace_files_are_vm_local_and_reject_escape_paths() {
    let (lua, _) = test_lua();
    lua.load("makefolder('a/b'); writefile('a/b/test.lua','return 7')")
        .exec()
        .unwrap();
    assert_eq!(
        lua.load("assert(isfile('a/b/test.lua')); return dofile('a/b/test.lua')")
            .eval::<i64>()
            .unwrap(),
        7
    );
    assert!(lua.load("writefile('../outside','x')").exec().is_err());
    assert!(lua
        .load("return isfile('../outside')")
        .eval::<bool>()
        .is_err());
}

#[test]
fn local_print_and_clipboard_are_captured_without_os_side_effects() {
    let (lua, _) = test_lua();
    lua.load("print('hello', 5); warn('careful'); setclipboard('local only')")
        .exec()
        .unwrap();
    let clipboard: String = lua.load("return getclipboard()").eval().unwrap();
    assert_eq!(clipboard, "local only");
    let messages: Table = lua.load("return takeconsole()").eval().unwrap();
    assert_eq!(
        messages
            .raw_get::<Table>(1)
            .unwrap()
            .get::<String>("text")
            .unwrap(),
        // Roblox (checked): print joins with spaces.
        "hello 5"
    );
    assert_eq!(
        messages
            .raw_get::<Table>(2)
            .unwrap()
            .get::<String>("level")
            .unwrap(),
        "warn"
    );
}

#[test]
fn json_helpers_use_the_registered_world_value_codec() {
    let (lua, _) = test_lua();
    let result: String = lua
        .load("return jsonencode({x=3, ok=true})")
        .eval()
        .unwrap();
    assert!(result.contains("\"x\":3"));
    assert_eq!(
        lua.load("local t=jsondecode('{\"x\":3}'); return t.x")
            .eval::<i64>()
            .unwrap(),
        3
    );
}

#[test]
fn base64_and_sha256_use_bounded_rust_codecs() {
    let (lua, _) = test_lua();
    assert_eq!(
        lua.load("return base64decode(base64encode('hi'))")
            .eval::<String>()
            .unwrap(),
        "hi"
    );
    assert_eq!(
        lua.load("return crypt.hash('abc','sha256')")
            .eval::<String>()
            .unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        lua.load("return crypt.hash('abc','blake3')")
            .eval::<String>()
            .unwrap(),
        "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
    );
}

#[test]
fn custom_asset_resolution_is_workspace_scoped() {
    let (lua, _) = test_lua();
    lua.load("writefile('folder/a b.png','asset')")
        .exec()
        .unwrap();
    let uri: String = lua
        .load("return getcustomasset('folder/a b.png')")
        .eval()
        .unwrap();
    assert_eq!(resolve_workspace_asset(&lua, &uri).unwrap(), b"asset");
    assert!(resolve_workspace_asset(&lua, "rbxasset://workspace/../../secret").is_none());
}

#[test]
fn lz4_raw_codec_roundtrips_and_checks_declared_size() {
    let (lua, _) = test_lua();
    assert_eq!(
        lua.load("return lz4decompress(lz4compress('hello'))")
            .eval::<String>()
            .unwrap(),
        "hello"
    );
    assert!(lua
        .load("return lz4decompress(lz4compress('hello'), 4)")
        .eval::<String>()
        .is_err());
    assert!(lua
        .load("return lz4decompress('\\0\\0\\0')")
        .eval::<String>()
        .is_err());

    // Verify match lengths 15..=18 (4-bit nibbles 11..=14) do not read
    // spurious length-extension bytes.
    for match_len in 15usize..=18 {
        let nibble = (match_len - 4) as u8;
        let mut block = Vec::new();
        // 1 literal 'a', then a match of `match_len` at offset 1, then 12 terminal literals.
        block.push((1u8 << 4) | nibble);
        block.push(b'a');
        block.extend_from_slice(&1u16.to_le_bytes());
        block.push(12u8 << 4);
        block.extend_from_slice(b"123456789012");
        let out = lz4_decompress(&block).unwrap();
        let mut expected = vec![b'a'; 1 + match_len];
        expected.extend_from_slice(b"123456789012");
        assert_eq!(out, expected, "match_len={match_len}");
    }
}

#[test]
fn lz4_compress_achieves_real_compression_and_roundtrips_edges_and_256k_boundary() {
    let (lua, _) = test_lua();

    // Exhaustive edge lengths 0..=64 across RLE, phrase-repeating, and pseudo-random patterns.
    let mut prng = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next_byte = || -> u8 {
        prng ^= prng << 13;
        prng ^= prng >> 7;
        prng ^= prng << 17;
        (prng & 0xff) as u8
    };
    for len in 0usize..=64 {
        let rle = vec![b'x'; len];
        let phrase: Vec<u8> = b"rove-lz4-block!"
            .iter()
            .copied()
            .cycle()
            .take(len)
            .collect();
        let random: Vec<u8> = (0..len).map(|_| next_byte()).collect();
        for (kind, sample) in [("rle", rle), ("phrase", phrase), ("random", random)] {
            let compressed = lz4_compress(&sample).unwrap();
            let roundtrip = lz4_decompress(&compressed).unwrap();
            assert_eq!(roundtrip, sample, "kind={kind} len={len}");

            lua.globals()
                .set("sample_bytes", lua.create_string(&sample).unwrap())
                .unwrap();
            let lua_roundtrip: mlua::LuaString = lua
                .load("return lz4decompress(lz4compress(sample_bytes), #sample_bytes)")
                .eval()
                .unwrap();
            assert_eq!(
                lua_roundtrip.as_bytes().as_ref(),
                sample.as_slice(),
                "lua roundtrip kind={kind} len={len}"
            );
        }
    }

    // Extension-byte boundaries on literals and match lengths.
    for (lit_prefix_len, repeat_len) in [
        (0usize, 19usize),
        (14, 18),
        (15, 19),
        (16, 20),
        (269, 273),
        (270, 274),
        (271, 275),
        (600, 600),
    ] {
        let mut data = Vec::with_capacity(lit_prefix_len + repeat_len + 16);
        for i in 0..lit_prefix_len {
            data.push(((i * 73 + 19) & 0xff) as u8);
        }
        for i in 0..repeat_len {
            data.push(b"ABCD"[i % 4]);
        }
        data.extend_from_slice(b"terminal_tail_12");
        let compressed = lz4_compress(&data).unwrap();
        assert_eq!(lz4_decompress(&compressed).unwrap(), data);
    }

    // 16 KiB repetitive structured input must genuinely compress much smaller than input.
    let record = b"{\"class\":\"Part\",\"anchored\":false,\"position\":[12.5,64.0,-32.25],\"tag\":\"rove\"}";
    let mut repetitive_16k = Vec::with_capacity(16 * 1024);
    while repetitive_16k.len() + record.len() <= 16 * 1024 {
        repetitive_16k.extend_from_slice(record);
    }
    repetitive_16k.resize(16 * 1024, b'.');
    let compressed_16k = lz4_compress(&repetitive_16k).unwrap();
    assert!(
        compressed_16k.len() < repetitive_16k.len() / 8,
        "expected strong compression on 16 KiB repetitive payload: {} vs {}",
        compressed_16k.len(),
        repetitive_16k.len()
    );
    assert_eq!(lz4_decompress(&compressed_16k).unwrap(), repetitive_16k);

    // 96 KiB input exercising >64 KiB match offset window limits cleanly.
    let mut windowed = Vec::with_capacity(96 * 1024);
    windowed.extend_from_slice(b"HEADER_MARKER_1234567890_UNIQUE!");
    while windowed.len() < 70 * 1024 {
        windowed.push(next_byte());
    }
    windowed.extend_from_slice(b"HEADER_MARKER_1234567890_UNIQUE!");
    windowed.resize(96 * 1024, b'Z');
    let compressed_windowed = lz4_compress(&windowed).unwrap();
    assert_eq!(lz4_decompress(&compressed_windowed).unwrap(), windowed);

    // Exact 256 KiB boundary roundtrips (both highly compressible and incompressible) + >256 KiB rejection.
    let max_repetitive: Vec<u8> = b"0123456789abcdef_rove_lz4_256k__"
        .iter()
        .copied()
        .cycle()
        .take(256 * 1024)
        .collect();
    let compressed_max_rep = lz4_compress(&max_repetitive).unwrap();
    assert!(compressed_max_rep.len() < 4096);
    assert_eq!(lz4_decompress(&compressed_max_rep).unwrap(), max_repetitive);

    let max_random: Vec<u8> = (0..256 * 1024).map(|_| next_byte()).collect();
    let compressed_max_rand = lz4_compress(&max_random).unwrap();
    assert_eq!(lz4_decompress(&compressed_max_rand).unwrap(), max_random);

    let oversized = vec![b'a'; 256 * 1024 + 1];
    assert!(lz4_compress(&oversized).is_err());
    lua.globals()
        .set("oversized_bytes", lua.create_string(&oversized).unwrap())
        .unwrap();
    assert!(lua
        .load("return lz4compress(oversized_bytes)")
        .eval::<mlua::LuaString>()
        .is_err());
}

#[test]
fn clipboard_and_base64_aliases_share_closures_and_roundtrip_binary() {
    let (lua, _) = test_lua();
    let ok: bool = lua
        .load(
            r#"
        assert(rawequal(setclipboard, toclipboard))
        assert(rawequal(setclipboard, setrbxclipboard))
        toclipboard("from_toclipboard")
        assert(getclipboard() == "from_toclipboard")
        setrbxclipboard("from_setrbxclipboard")
        assert(getclipboard() == "from_setrbxclipboard")

        assert(rawequal(base64encode, base64_encode))
        assert(rawequal(base64encode, base64.encode))
        assert(rawequal(base64encode, crypt.base64encode))
        assert(rawequal(base64encode, crypt.base64_encode))
        assert(rawequal(base64encode, crypt.base64.encode))

        assert(rawequal(base64decode, base64_decode))
        assert(rawequal(base64decode, base64.decode))
        assert(rawequal(base64decode, crypt.base64decode))
        assert(rawequal(base64decode, crypt.base64_decode))
        assert(rawequal(base64decode, crypt.base64.decode))

        local raw = "\0\1\2\253\254\255binary\0payload"
        local encoded = base64_encode(raw)
        assert(base64.encode(raw) == encoded)
        assert(crypt.base64_encode(raw) == encoded)
        assert(base64_decode(encoded) == raw)
        assert(base64.decode(encoded) == raw)
        assert(crypt.base64decode(encoded) == raw)
        assert(crypt.base64_decode(encoded) == raw)
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(ok);
    assert_eq!(
        clipboard_text(&lua).as_deref(),
        Some("from_setrbxclipboard")
    );
}

#[test]
fn executor_closures_are_marked_while_engine_globals_stay_unmarked_and_isolated() {
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(&json!({"version":1,"sequence":0,"nodes": []}), None).unwrap(),
    ));
    super::super::integrity::install(&lua).unwrap();
    super::super::scheduler::install(
        &lua,
        &Rc::new(RefCell::new(super::super::scheduler::Scheduler::new())),
    )
    .unwrap();
    super::super::closures::install(&lua).unwrap();
    super::super::world::install(&lua, &world).unwrap();
    install(&lua, &world).unwrap();
    super::super::lifecycle::install(&lua, &world).unwrap();

    let ok: bool = lua
        .load(
            r#"
        local executor_fns = {
            getgenv, loadstring, printidentity, takeconsole,
            setclipboard, toclipboard, setrbxclipboard, getclipboard,
            isfile, isfolder, makefolder, readfile, readfilechunk,
            getfileinfo, setworkspacequota, writefile, appendfile,
            listfiles, delfile, delfolder, loadfile, dofile,
            getcustomasset, getcustomassetdata,
            jsonencode, jsondecode,
            base64encode, base64_encode, base64.encode,
            base64decode, base64_decode, base64.decode,
            zstdcompress, zstddecompress, lz4compress, lz4decompress,
            hmac, crypt.hash, crypt.hmac, crypt.generatebytes,
            crypt.generatekey, crypt.encrypt, crypt.decrypt,
            crypt.base64encode, crypt.base64decode,
            crypt.base64_encode, crypt.base64_decode,
            fs.readfile, filesystem.writefile,
            saveinstance, saveplace, GetObjects,
            getfflag, setfflag, messagebox,
        }
        for index, fn_val in ipairs(executor_fns) do
            assert(type(fn_val) == "function", "missing function at " .. tostring(index))
            assert(isexecutorclosure(fn_val), "expected executor closure at " .. tostring(index))
        end

        writefile("exec_chunk.lua", "return 123")
        local compiled_str = assert(loadstring("return 456"))
        local compiled_file = assert(loadfile("exec_chunk.lua"))
        assert(isexecutorclosure(compiled_str))
        assert(isexecutorclosure(compiled_file))

        local engine_fns = {
            print, warn, tick, time, collectgarbage, require,
            tostring, tonumber, type, typeof, pcall, xpcall,
            math.sin, string.sub, table.insert, Instance.new,
        }
        for index, fn_val in ipairs(engine_fns) do
            assert(type(fn_val) == "function", "missing engine function at " .. tostring(index))
            assert(not isexecutorclosure(fn_val), "engine function marked at " .. tostring(index))
        end

        local renv = getrenv()
        for _, forbidden in ipairs({
            "getgenv", "getrenv", "readfile", "writefile",
            "setclipboard", "toclipboard", "setrbxclipboard", "getclipboard",
            "base64encode", "base64_encode", "base64", "crypt",
            "lz4compress", "lz4decompress", "zstdcompress", "zstddecompress",
            "jsonencode", "jsondecode", "fs", "filesystem",
            "saveinstance", "saveplace", "GetObjects",
            "getfflag", "setfflag", "messagebox",
        }) do
            assert(renv[forbidden] == nil, "leaked into getrenv: " .. forbidden)
        end
        assert(renv.print == print and renv.warn == warn and renv.tick == tick and renv.time == time)
        -- Roblox's disabled loadstring, not the executor's.
        assert(renv.loadstring ~= loadstring and select(2, pcall(renv.loadstring, "return 1")):find("not available"))
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(ok);
}

#[test]
fn saveinstance_internal_helpers_and_the_getgenv_iterator_are_executor_closures() {
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(&json!({"version":1,"sequence":0,"nodes": []}), None).unwrap(),
    ));
    super::super::integrity::install(&lua).unwrap();
    super::super::scheduler::install(
        &lua,
        &Rc::new(RefCell::new(super::super::scheduler::Scheduler::new())),
    )
    .unwrap();
    super::super::closures::install(&lua).unwrap();
    super::super::world::install(&lua, &world).unwrap();
    install(&lua, &world).unwrap();
    super::super::lifecycle::install(&lua, &world).unwrap();

    let ok: bool = lua
        .load(
            r#"
        local iter = getmetatable(getgenv()).__iter
        assert(type(iter) == "function" and isexecutorclosure(iter), "getgenv().__iter is not marked")
        assert(isexecutorclosure(getrenv), "getrenv is not marked")

        -- Everything saveinstance and synsaveinstance keep alive is Rove's own:
        -- the loader's Luau helpers and the host functions they call (bundled
        -- source, helper texts, cache read and write). All of it is marked, so
        -- filtergc("function") does not hand it out as game functions.
        local seen, natives = {}, 0
        local function walk(fn)
            if seen[fn] then return end
            seen[fn] = true
            assert(isexecutorclosure(fn), "unmarked saveinstance helper: " .. tostring(debug.info(fn, "n")))
            if iscclosure(fn) then
                natives += 1
                return
            end
            for _, upvalue in pairs(debug.getupvalues(fn)) do
                if type(upvalue) == "function" then walk(upvalue) end
            end
        end
        walk(synsaveinstance)
        walk(saveinstance)
        -- source_text, helper_texts, cache_read, cache_write and the native writer's two.
        assert(natives >= 6, "expected the host helpers behind saveinstance, found " .. natives)
        for _, candidate in ipairs(filtergc("function")) do
            assert(not seen[candidate] and candidate ~= iter, "filtergc lists a saveinstance helper")
        end
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(ok);
}

#[test]
fn fflags_strip_prefixes_enforce_512_cap_and_messagebox_records_headless_notice() {
    let (lua, _) = test_lua();
    let ok: bool = lua
        .load(
            r#"
        assert(getfflag("DebugTest") == nil)
        assert(getfflag("FFlagDebugTest") == nil)
        assert(setfflag("DebugTest", "true") == true)
        assert(getfflag("DebugTest") == "true")
        assert(getfflag("FFlagDebugTest") == "true")
        assert(getfflag("DFFlagDebugTest") == "true")

        assert(setfflag("DFIntMaxFrameRate", 240) == true)
        assert(getfflag("MaxFrameRate") == 240)
        assert(getfflag("FIntMaxFrameRate") == 240)
        assert(getfflag("DFIntMaxFrameRate") == 240)

        assert(setfflag("FStringRegionTag", "us-west") == true)
        assert(getfflag("DFStringRegionTag") == "us-west")
        assert(getfflag("RegionTag") == "us-west")

        assert(setfflag("BoolFlagTest", false) == true)
        assert(getfflag("FFlagBoolFlagTest") == false)

        -- Fill remaining slots up to 512 distinct normalized keys.
        for idx = 5, 512 do
            assert(setfflag("FFlagSlot_" .. tostring(idx), tostring(idx)) == true)
        end
        -- Updating an existing key at capacity succeeds, while a 513th distinct key errors.
        assert(setfflag("DebugTest", "updated") == true)
        assert(getfflag("FFlagDebugTest") == "updated")
        assert(not pcall(setfflag, "FFlagOverflow_513", "1"))
        assert(not pcall(getfflag, ""))
        assert(not pcall(setfflag, "BadTable", {}))

        assert(messagebox("Operation completed", "Rove", 0) == 1)
        assert(messagebox("Headless notice") == 1)
        assert(not pcall(messagebox, 123))
        assert(not pcall(messagebox, "txt", 456))
        assert(not pcall(messagebox, "txt", "cap", "not_int"))

        local logs = takeconsole()
        assert(#logs == 2)
        assert(logs[1].level == "info" and logs[1].text == "[Rove] Operation completed")
        assert(logs[2].level == "info" and logs[2].text == "Headless notice")
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(ok);
}

#[test]
fn saveinstance_and_getobjects_roundtrip_hierarchy_refs_properties_and_options() {
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({
                "version": 1,
                "sequence": 1,
                "local_player": "plr1",
                "services": {
                    "Workspace": "ws",
                    "Players": "players"
                },
                "nodes": [
                    {
                        "id": "game",
                        "class_name": "DataModel",
                        "name": "Game",
                        "parent": null,
                        "properties": {}
                    },
                    {
                        "id": "ws",
                        "class_name": "Workspace",
                        "name": "Workspace",
                        "parent": "game",
                        "properties": {}
                    },
                    {
                        "id": "players",
                        "class_name": "Players",
                        "name": "Players",
                        "parent": "game",
                        "properties": { "LocalPlayer": { "$ref": "plr1" } }
                    },
                    {
                        "id": "plr1",
                        "class_name": "Player",
                        "name": "LocalHero",
                        "parent": "players",
                        "properties": {
                            "UserId": 1001,
                            "Character": { "$ref": "char1" }
                        }
                    },
                    {
                        "id": "char1",
                        "class_name": "Model",
                        "name": "LocalHero",
                        "parent": "ws",
                        "properties": {}
                    },
                    {
                        "id": "char_hrp",
                        "class_name": "Part",
                        "name": "HumanoidRootPart",
                        "parent": "char1",
                        "properties": {
                            "Size": { "$vector3": [2.0, 2.0, 1.0] },
                            "CFrame": {
                                "$cframe": {
                                    "position": [0.0, 5.0, 0.0],
                                    "rotation": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
                                }
                            }
                        }
                    }
                ]
            }),
            None,
        )
        .unwrap(),
    ));
    let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &scheduler).unwrap();
    super::super::install_bindings(&lua, &world).unwrap();

    let ok: bool = lua
        .load(
            r#"
        assert(rawequal(saveinstance, saveplace))
        assert(isexecutorclosure(saveinstance))
        assert(isexecutorclosure(GetObjects))
        assert(isexecutorclosure(game.GetObjects))

        -- Build a 3D Model + GUI + Script hierarchy with Ref links.
        local model = Instance.new("Model", workspace)
        model.Name = "Fortress"

        local core = Instance.new("Part", model)
        core.Name = "Core"
        core.Size = Vector3.new(8, 4, 12)
        local expectedCf = CFrame.new(15, 25, -35) * CFrame.Angles(0, math.pi / 2, 0)
        core.CFrame = expectedCf
        core.Anchored = true
        core.CanCollide = false
        core.Transparency = 0.25
        core.Color = Color3.fromRGB(64, 128, 255)
        core.Material = Enum.Material.Neon
        core.Shape = Enum.PartType.Block
        model.PrimaryPart = core

        local turret = Instance.new("Part", model)
        turret.Name = "Turret"
        turret.Size = Vector3.new(2, 6, 2)
        turret.CFrame = CFrame.new(15, 30, -35)
        turret.Anchored = false
        turret.CanCollide = true
        turret.Shape = Enum.PartType.Cylinder

        local att0 = Instance.new("Attachment", core)
        att0.Name = "CoreAtt"
        att0.CFrame = CFrame.new(0, 2, 0)

        local att1 = Instance.new("Attachment", turret)
        att1.Name = "TurretAtt"
        att1.CFrame = CFrame.new(0, -3, 0)

        local weld = Instance.new("WeldConstraint", model)
        weld.Name = "CoreTurretWeld"
        weld.Part0 = core
        weld.Part1 = turret

        local align = Instance.new("AlignPosition", model)
        align.Name = "TurretAlign"
        align.Attachment0 = att0
        align.Attachment1 = att1

        local gui = Instance.new("ScreenGui", model)
        gui.Name = "FortressHud"
        local panel = Instance.new("Frame", gui)
        panel.Name = "MainPanel"
        panel.Size = UDim2.new(0.5, 120, 0.25, 40)
        panel.Position = UDim2.new(0.1, 8, 0.2, 16)
        panel.AnchorPoint = Vector2.new(0.5, 0.5)
        panel.BackgroundColor3 = Color3.new(0.2, 0.4, 0.8)

        local label = Instance.new("TextLabel", panel)
        label.Name = "StatusLabel"
        label.Text = "Shield <100%> & 'Online'"
        label.TextSize = 22
        label.TextXAlignment = Enum.TextXAlignment.Left

        local icon = Instance.new("ImageLabel", panel)
        icon.Name = "BadgeIcon"
        icon.Image = "rbxassetid://987654321"

        local ls = Instance.new("LocalScript", model)
        ls.Name = "Controller"
        ls.Source = "local status = 'ready & <ok>'\nreturn status"

        -- Rove's own writer; plain saveinstance runs UniversalSynSaveInstance.
        local savedPath = saveinstance(model, { FilePath = "models/fortress.rbxmx", Native = true })
        assert(savedPath == "models/fortress.rbxmx")
        assert(isfile("models/fortress.rbxmx"))

        local xml = readfile("models/fortress.rbxmx")
        assert(xml:find('<roblox xmlns:xmime="http://www.w3.org/2005/05/xmlmime" version="4">', 1, true) ~= nil)
        assert(xml:find('<CoordinateFrame name="CFrame">', 1, true) ~= nil)
        assert(xml:find('<Content name="Image"><url>rbxassetid://987654321</url></Content>', 1, true) ~= nil)
        assert(xml:find('<ProtectedString name="Source">', 1, true) ~= nil)
        assert(xml:find('<Ref name="PrimaryPart">RBX', 1, true) ~= nil)
        assert(xml:find('<Ref name="Part0">RBX', 1, true) ~= nil)
        assert(xml:find('<Ref name="Attachment0">RBX', 1, true) ~= nil)

        -- Round-trip via game:GetObjects(getcustomasset(...)) and global GetObjects(...).
        local customUri = getcustomasset("models/fortress.rbxmx")
        local loadedList = game:GetObjects(customUri)
        assert(type(loadedList) == "table" and #loadedList == 1)
        local copy = loadedList[1]
        assert(copy.ClassName == "Model" and copy.Name == "Fortress" and copy.Parent == nil)

        local copyCore = copy:FindFirstChild("Core")
        local copyTurret = copy:FindFirstChild("Turret")
        assert(copyCore ~= nil and copyTurret ~= nil)
        assert(copy.PrimaryPart == copyCore)
        assert(copyCore.Size == Vector3.new(8, 4, 12))
        assert(copyCore.CFrame:FuzzyEq(expectedCf))
        assert((copyCore.Position - Vector3.new(15, 25, -35)).Magnitude < 1e-4)
        assert(copyCore.Anchored == true and copyCore.CanCollide == false)
        assert(math.abs(copyCore.Transparency - 0.25) < 1e-5)
        assert(math.abs(copyCore.Color.R - 64 / 255) < 1e-3 and math.abs(copyCore.Color.B - 1) < 1e-3)
        assert(copyCore.Material == Enum.Material.Neon)
        assert(copyTurret.Shape == Enum.PartType.Cylinder)

        local copyWeld = copy:FindFirstChild("CoreTurretWeld")
        assert(copyWeld ~= nil and copyWeld.Part0 == copyCore and copyWeld.Part1 == copyTurret)

        local copyAlign = copy:FindFirstChild("TurretAlign")
        assert(copyAlign ~= nil)
        assert(copyAlign.Attachment0 == copyCore:FindFirstChild("CoreAtt"))
        assert(copyAlign.Attachment1 == copyTurret:FindFirstChild("TurretAtt"))

        local copyPanel = copy:FindFirstChild("FortressHud"):FindFirstChild("MainPanel")
        assert(copyPanel.Size == UDim2.new(0.5, 120, 0.25, 40))
        assert(copyPanel.Position == UDim2.new(0.1, 8, 0.2, 16))
        assert(copyPanel.AnchorPoint == Vector2.new(0.5, 0.5))
        local copyLabel = copyPanel:FindFirstChild("StatusLabel")
        assert(copyLabel.Text == "Shield <100%> & 'Online'")
        assert(copyLabel.TextXAlignment == Enum.TextXAlignment.Left)
        assert(copyPanel:FindFirstChild("BadgeIcon").Image == "rbxassetid://987654321")

        -- Verify re-saving the loaded copy preserves LocalScript Source too.
        local reXml = saveinstance(copy:FindFirstChild("Controller"), {
            FileName = "models/controller_only.rbxmx",
            ReturnString = true,
        })
        assert(reXml:find("ready &amp; &lt;ok&gt;", 1, true) ~= nil)

        -- Also load via relative workspace path using global GetObjects.
        local relLoaded = GetObjects("models/fortress.rbxmx")
        assert(#relLoaded == 1 and relLoaded[1].Name == "Fortress")

        -- Verify Decompile = true, RemovePlayerCharacters = true, NilInstances = true, and default place.rbxlx.
        local orphan = Instance.new("Part")
        orphan.Name = "DetachedOrb"
        local bytecodeMod = Instance.new("ModuleScript", workspace)
        bytecodeMod.Name = "DecompiledModule"
        local origDecompile = decompile
        getgenv().decompile = function(scr)
            if scr == bytecodeMod then
                return "return { answer = 77 }"
            end
            return origDecompile(scr)
        end

        local placeXml = saveplace({
            Decompile = true,
            RemovePlayerCharacters = true,
            NilInstances = true,
            ReturnString = true,
        })
        assert(isfile("place.rbxlx"))
        assert(placeXml:find("HumanoidRootPart", 1, true) == nil)
        assert(placeXml:find("Nil Instances", 1, true) ~= nil)
        assert(placeXml:find("DetachedOrb", 1, true) ~= nil)
        assert(placeXml:find("return { answer = 77 }", 1, true) ~= nil)
        getgenv().decompile = origDecompile

        -- Verify workspace quota enforcement on saveinstance.
        setworkspacequota(131072, 1048576)
        local pad = string.rep("x", 131000)
        -- Fill the workspace to within a byte of its limit.
        for _, size in { 131000, 16384, 1024, 64, 1 } do
            local n = 0
            while n < 64 and pcall(writefile, "pad_" .. size .. "_" .. n .. ".bin", string.rep("x", size)) do
                n += 1
            end
        end
        assert(not pcall(saveinstance, model, { FilePath = "models/over_quota.rbxmx", Native = true }))
        return true
    "#,
        )
        .eval()
        .unwrap();
    assert!(ok);
    super::super::host_io_bindings::close(&lua);
}

#[test]
fn http_post_forwards_post_request_headers_and_isolates_executor_closures() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/submit", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for expected_ct in ["application/json", "text/plain"] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut header_buf = Vec::new();
            while !header_buf.ends_with(b"\r\n\r\n") {
                let mut byte = [0u8; 1];
                stream.read_exact(&mut byte).unwrap();
                header_buf.push(byte[0]);
                assert!(header_buf.len() < 16_384);
            }
            let header_text = String::from_utf8_lossy(&header_buf);
            let header_lower = header_text.to_ascii_lowercase();
            assert!(
                header_text.starts_with("POST /submit HTTP/1.1\r\n"),
                "unexpected request line: {header_text}"
            );
            assert!(
                header_lower.contains(&format!("\r\ncontent-type: {expected_ct}\r\n")),
                "missing expected content-type {expected_ct} in {header_text}"
            );
            let content_len = header_lower
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let mut body = vec![0u8; content_len];
            stream.read_exact(&mut body).unwrap();
            let reply = format!("ack:{}", String::from_utf8_lossy(&body));
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply.len(),
                reply
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
    });

    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({
                "version": 1,
                "sequence": 0,
                "nodes": [{
                    "id": "game",
                    "class_name": "DataModel",
                    "name": "game",
                    "parent": null,
                    "properties": {}
                }]
            }),
            None,
        )
        .unwrap(),
    ));
    let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &scheduler).unwrap();
    super::super::install_bindings(&lua, &world).unwrap();

    let func = lua
        .load(
            r#"
        local targetUrl = ...
        assert(rawequal(HttpPost, httppost))
        assert(rawequal(HttpPost, http.HttpPost))
        assert(rawequal(game.HttpPost, game.HttpPostAsync))

        for idx, fn_val in ipairs({
            HttpPost, httppost, http.HttpPost, game.HttpPost, game.HttpPostAsync,
            saveinstance, saveplace, GetObjects, game.GetObjects,
            getfflag, setfflag, messagebox,
        }) do
            assert(isexecutorclosure(fn_val), "unmarked closure at " .. tostring(idx))
            assert(checkclosure(fn_val), "checkclosure false at " .. tostring(idx))
            assert(isourclosure(fn_val), "isourclosure false at " .. tostring(idx))
        end

        local renv = getrenv()
        for _, sym in ipairs({
            "HttpPost", "httppost", "saveinstance", "saveplace",
            "GetObjects", "getfflag", "setfflag", "messagebox",
        }) do
            assert(renv[sym] == nil, "symbol leaked into getrenv: " .. sym)
        end
        for _, candidate in ipairs(filtergc("function")) do
            assert(not isexecutorclosure(candidate))
        end

        -- Validation checks
        assert(not pcall(HttpPost, 123, "body"))
        assert(not pcall(HttpPost, targetUrl, 123))
        assert(not pcall(HttpPost, targetUrl, "body", 999))
        assert(not pcall(HttpPost, targetUrl, "body", "text/plain", "not_bool"))
        assert(not pcall(HttpPost, targetUrl, "body", "text/plain", false, "not_table"))
        assert(not pcall(function() return game.HttpPost(Instance.new("Folder"), targetUrl, "x") end))

        local r1 = HttpPost(targetUrl, '{"ping":1}')
        local r2 = game:HttpPostAsync(targetUrl, "hello-post", "text/plain", false, { ["X-Test"] = "ok" })
        return r1, r2
    "#,
        )
        .into_function()
        .unwrap();

    let task = super::super::scheduler::enqueue_with_policy(
        &lua,
        func,
        MultiValue::from_vec(vec![Value::String(lua.create_string(&url).unwrap())]),
        super::super::scheduler::TaskPolicy::default(),
    )
    .unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    let values = loop {
        super::super::host_io_bindings::pump(&lua).unwrap();
        super::super::scheduler::step(&lua, &scheduler, Instant::now(), Duration::from_millis(10));
        match super::super::scheduler::take_outcome(&scheduler, &task) {
            Some(super::super::scheduler::TaskOutcome::Completed(vals)) => break vals,
            Some(super::super::scheduler::TaskOutcome::Error(e)) => panic!("HttpPost task failed: {e}"),
            _ => {}
        }
        assert!(Instant::now() < deadline, "HttpPost task timed out");
        std::thread::sleep(Duration::from_millis(2));
    };

    assert_eq!(values[0].as_string().unwrap().to_str().unwrap(), "ack:{\"ping\":1}");
    assert_eq!(values[1].as_string().unwrap().to_str().unwrap(), "ack:hello-post");
    super::super::host_io_bindings::close(&lua);
    server.join().unwrap();
}

#[test]
fn workspace_dir_persists_files_across_clients_and_sees_outside_edits() {
    let dir = std::env::temp_dir().join(format!("rove-ws-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::env::set_var("ROVE_WORKSPACE_DIR", &dir);
    {
        let (lua, _) = test_lua();
        lua.load(r#"
            makefolder("saves/old")
            writefile("saves/a.txt", "one")
            appendfile("saves/a.txt", "+two")
            writefile("saves/old/gone.txt", "x")
            delfolder("saves/old")
        "#).exec().unwrap();
    }
    assert_eq!(std::fs::read_to_string(dir.join("saves/a.txt")).unwrap(), "one+two");
    assert!(!dir.join("saves/old").exists());
    // A second client (a new VM) starts with the saved files.
    let (lua, _) = test_lua();
    assert_eq!(lua.load(r#"return readfile("saves/a.txt")"#).eval::<String>().unwrap(), "one+two");
    // An edit made outside the client (the web file browser) shows up.
    std::fs::write(dir.join("saves/b.txt"), "from the browser").unwrap();
    std::fs::remove_file(dir.join("saves/a.txt")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(lua.load(r#"return readfile("saves/b.txt")"#).eval::<String>().unwrap(), "from the browser");
    assert!(!lua.load(r#"return isfile("saves/a.txt")"#).eval::<bool>().unwrap());
    std::env::remove_var("ROVE_WORKSPACE_DIR");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn saveinstance_writes_every_property_as_the_type_studio_loads() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use md5::Digest as _;

    // What a live client holds for replicated instances: SharedString and BinaryString
    // values as text (or `$bytes_hex`), replication-only twins of saved properties, an enum
    // as a plain number, and an empty classic content id next to its newer twin. Studio
    // refused a place saved from these ("Invalid type conversion from string to SharedString").
    let identity = json!([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
    let block = "CSGPHS\0\0\0\0BLOCK";
    let attributes = "\u{1}\0\0\0\u{2}\0\0\0hp\u{3}\u{1}";
    let leg = |id: &str, name: &str| {
        json!({
            "id": id, "class_name": "MeshPart", "name": name, "parent": "rig",
            "properties": {
                "PhysicalConfigData": block,
                "PhysicsData": { "$bytes_hex": "00ff10" },
                "MeshContent": "rbxassetid://3112043745",
                "MeshId": "",
                "TextureID": "rbxassetid://77",
                "CollisionGroupReplicate": "Players",
                "AttributesReplicate": attributes,
                "Color3uint8": { "$color3": [1.0, 0.5, 0.0] },
                "Material": 256,
                "RenderFidelityReplicate": 1,
                "Reflectance": 0,
                "Transparency": 0.5,
                "NetworkIsSleeping": true,
                "ReplicationPV": { "$cframe": { "position": [9.0, 9.0, 9.0], "rotation": identity } },
                "Size": { "$vector3": [1.0, 2.0, 3.0] },
                "CFrame": { "$cframe": { "position": [4.0, 5.0, 6.0], "rotation": identity } }
            }
        })
    };
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({
                "version": 1, "sequence": 1,
                "services": { "Workspace": "ws" },
                "nodes": [
                    { "id": "game", "class_name": "DataModel", "name": "Game", "parent": null, "properties": {} },
                    { "id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {} },
                    { "id": "rig", "class_name": "Model", "name": "Rig", "parent": "ws", "properties": {
                        "ModelMeshData": "",
                        "SlimHash": "slim-bytes",
                        "WorldPivotData": { "$cframe": { "position": [1.0, 2.0, 3.0], "rotation": identity } }
                    } },
                    leg("leg1", "LeftLeg"),
                    leg("leg2", "RightLeg"),
                    { "id": "vol", "class_name": "NumberValue", "name": "Volume", "parent": "rig", "properties": { "Value": 3 } },
                    { "id": "count", "class_name": "IntValue", "name": "Count", "parent": "rig", "properties": { "Value": 7.0 } }
                ]
            }),
            None,
        )
        .unwrap(),
    ));
    let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &scheduler).unwrap();
    super::super::install_bindings(&lua, &world).unwrap();
    let xml: String = lua
        .load(r#"return saveinstance(workspace.Rig, { FilePath = "rig.rbxmx", ReturnString = true })"#)
        .eval()
        .unwrap();
    super::super::host_io_bindings::close(&lua);

    let has = |needle: &str| xml.contains(needle);
    let key = |bytes: &[u8]| STANDARD.encode(md5::Md5::digest(bytes));

    // SharedString properties: a key in the instance, the bytes once in the table.
    let block_key = key(block.as_bytes());
    let slim_key = key(b"slim-bytes");
    assert_eq!(xml.matches(&format!("<SharedString name=\"PhysicalConfigData\">{block_key}</SharedString>")).count(), 2);
    assert!(has(&format!("<SharedString name=\"SlimHash\">{slim_key}</SharedString>")));
    assert_eq!(
        xml.matches(&format!("<SharedString md5=\"{block_key}\">{}</SharedString>", STANDARD.encode(block))).count(),
        1,
        "{xml}"
    );
    assert!(has(&format!("<SharedString md5=\"{slim_key}\">{}</SharedString>", STANDARD.encode("slim-bytes"))));
    let table = xml.find("\t<SharedStrings>\n").expect("shared string table");
    assert!(table > xml.rfind("</Item>").unwrap());
    assert!(xml[table..].ends_with("\t</SharedStrings>\n</roblox>\n"));
    // An empty SharedString is left out, and none is ever written as text.
    assert!(!has("ModelMeshData"));
    assert!(!has("<string name=\"PhysicalConfigData\"") && !has("<string name=\"SlimHash\""));

    // BinaryString: base64, from text or raw bytes; attributes under their saved name.
    assert!(has("<BinaryString name=\"PhysicsData\">AP8Q</BinaryString>"));
    assert!(has(&format!("<BinaryString name=\"AttributesSerialize\">{}</BinaryString>", STANDARD.encode(attributes))));

    // Replication-only names are saved under the name Studio loads, or not at all.
    assert!(has("<string name=\"CollisionGroup\">Players</string>"));
    assert!(has("<token name=\"RenderFidelity\">1</token>"));
    for gone in ["Replicate", "ReplicationPV", "NetworkIsSleeping", "Archivable"] {
        assert!(!has(gone), "{gone} should not be saved");
    }

    // Content: the newer type as <uri>, the classic one as <url>. The two names of one
    // address always carry the same address: Studio refuses a file in which they differ.
    assert!(has("<Content name=\"MeshContent\"><uri>rbxassetid://3112043745</uri></Content>"));
    assert!(has("<Content name=\"TextureID\"><url>rbxassetid://77</url></Content>"));
    assert!(has("<Content name=\"MeshId\"><url>rbxassetid://3112043745</url></Content>"));
    assert!(!has("<url></url>") && !has("<url/>"));

    // Enums, packed colours, optional CFrames and numbers by their declared type.
    assert!(has("<token name=\"Material\">256</token>"));
    assert!(has("<Color3uint8 name=\"Color3uint8\">4294934528</Color3uint8>"));
    assert!(has("<OptionalCoordinateFrame name=\"WorldPivotData\">\n"));
    assert!(has("<CFrame>\n") && has("</CFrame>\n") && has("</OptionalCoordinateFrame>\n"));
    assert!(has("<float name=\"Reflectance\">0</float>"));
    assert!(has("<float name=\"Transparency\">0.5</float>"));
    assert!(has("<double name=\"Value\">3</double>"));
    assert!(has("<int64 name=\"Value\">7</int64>"));
    assert!(has("<Vector3 name=\"Size\"><X>1</X><Y>2</Y><Z>3</Z></Vector3>"));
    assert!(has("<CoordinateFrame name=\"CFrame\">"));
}

#[test]
fn saveinstance_too_big_with_shared_strings_is_saved_without_them() {
    // A part whose collision data alone is bigger than the (lowered) size limit.
    let big = "CSGPHS".to_owned() + &"x".repeat(60_000);
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({
                "version": 1, "sequence": 1,
                "services": { "Workspace": "ws" },
                "nodes": [
                    { "id": "game", "class_name": "DataModel", "name": "Game", "parent": null, "properties": {} },
                    { "id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {} },
                    { "id": "rock", "class_name": "MeshPart", "name": "Rock", "parent": "ws", "properties": {
                        "PhysicalConfigData": big,
                        "MeshContent": "rbxassetid://1",
                        "Size": { "$vector3": [4.0, 4.0, 4.0] }
                    } }
                ]
            }),
            None,
        )
        .unwrap(),
    ));
    let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &scheduler).unwrap();
    super::super::install_bindings(&lua, &world).unwrap();
    let save = |options: &str| -> mlua::Result<String> {
        lua.load(format!("return saveinstance(workspace.Rock, {{ FilePath = 'rock.rbxmx', ReturnString = true{options} }})"))
            .eval()
    };

    // It fits: the data is saved.
    let full = save("").unwrap();
    assert!(full.contains("<SharedString name=\"PhysicalConfigData\">") && full.contains("\t<SharedStrings>\n"));
    assert!(full.len() > 80_000);

    // IgnoreSharedStrings leaves it out on request.
    let light = save(", IgnoreSharedStrings = true").unwrap();
    assert!(!light.contains("SharedString") && light.contains("<Content name=\"MeshContent\"><uri>rbxassetid://1</uri></Content>"));
    assert!(light.len() < 4_000, "{}", light.len());

    // Too big for the limit: saved without the data instead of failing.
    rbx_xml::set_xml_limit(20_000);
    let reduced = save("").unwrap();
    assert_eq!(reduced, light);
    // Too big even without it: a clear error, not a truncated file.
    rbx_xml::set_xml_limit(300);
    let error = save("").unwrap_err().to_string();
    assert!(error.contains("saveinstance XML output exceeds 96 MiB limit"), "{error}");
    rbx_xml::set_xml_limit(rbx_xml::MAX_XML_BYTES);
    super::super::host_io_bindings::close(&lua);
}

// Scripts ship their interfaces as Roblox models and load them with
// game:GetObjects("rbxassetid://N") (Rayfield does). Roblox delivers a model
// in its binary format.
#[test]
fn getobjects_downloads_a_roblox_asset_and_reads_the_binary_model_format() {
    use crate::animation_assets::{AnimationBackend, AssetError};
    use ::rbx_dom_weak::{
        types::{Color3, UDim, UDim2},
        InstanceBuilder, WeakDom,
    };
    use std::sync::Arc;

    let dom = WeakDom::new(
        InstanceBuilder::new("Folder").with_child(
            InstanceBuilder::new("ScreenGui")
                .with_name("Interface")
                .with_property("ResetOnSpawn", false)
                .with_child(
                    InstanceBuilder::new("Frame")
                        .with_name("Main")
                        .with_property("Size", UDim2::new(UDim::new(0.0, 500), UDim::new(0.0, 475)))
                        .with_property("BackgroundColor3", Color3::new(0.25, 0.5, 0.75))
                        .with_property("Visible", false)
                        .with_child(
                            InstanceBuilder::new("TextLabel")
                                .with_name("Title")
                                .with_property("Text", "Rayfield")
                                .with_property("TextSize", 14.0f32),
                        )
                        .with_child(
                            InstanceBuilder::new("UICorner")
                                .with_property("CornerRadius", UDim::new(0.0, 9)),
                        ),
                ),
        ),
    );
    let mut model = Vec::new();
    ::rbx_binary::to_writer(&mut model, &dom, dom.root().children()).unwrap();
    assert!(model.starts_with(b"<roblox!"));

    // An older version of the model, as an earlier download left it in the
    // asset cache. The owner has published the model again since (Rayfield
    // does, under the same id), and GetObjects must load what Roblox delivers now.
    let cached_dom = WeakDom::new(
        InstanceBuilder::new("Folder").with_child(InstanceBuilder::new("ScreenGui").with_name("OlderBuild")),
    );
    let mut cached = Vec::new();
    ::rbx_binary::to_writer(&mut cached, &cached_dom, cached_dom.root().children()).unwrap();

    struct Delivery {
        cached: Vec<u8>,
        current: Vec<u8>,
    }
    impl AnimationBackend for Delivery {
        fn load(&self, _: &str) -> Result<serde_json::Value, AssetError> {
            Err(AssetError::LocalUnavailable)
        }
        fn content_bytes(&self, reference: &str) -> Result<Vec<u8>, AssetError> {
            if reference == "rbxassetid://10804731440" {
                Ok(self.cached.clone())
            } else {
                Err(AssetError::LocalUnavailable)
            }
        }
        fn current_content_bytes(&self, reference: &str) -> Result<Vec<u8>, AssetError> {
            if reference == "rbxassetid://10804731440" {
                Ok(self.current.clone())
            } else {
                Err(AssetError::LocalUnavailable)
            }
        }
    }

    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({
                "version": 1,
                "sequence": 1,
                "services": { "Workspace": "ws" },
                "nodes": [
                    { "id": "game", "class_name": "DataModel", "name": "Game", "parent": null, "properties": {} },
                    { "id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {} }
                ]
            }),
            None,
        )
        .unwrap(),
    ));
    let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &scheduler).unwrap();
    super::super::install_bindings(&lua, &world).unwrap();
    lua.globals().set("model_bytes", lua.create_string(&model).unwrap()).unwrap();

    // Without a delivery service the asset cannot be fetched, and the call says so.
    let error = lua
        .load(r#"return tostring(select(2, pcall(game.GetObjects, game, "rbxassetid://10804731440")))"#)
        .eval::<String>()
        .unwrap();
    assert!(error.contains("rbxassetid://10804731440") && error.contains("downloaded"), "{error}");

    lua.set_app_data(Arc::new(Delivery { cached, current: model }) as Arc<dyn AnimationBackend>);
    lua.load(
        r#"
        local function check(objects)
            assert(type(objects) == "table" and #objects == 1, "one root object")
            local gui = objects[1]
            assert(gui.ClassName == "ScreenGui" and gui.Name == "Interface" and gui.Parent == nil)
            assert(gui.ResetOnSpawn == false)
            local main = gui.Main
            assert(main.ClassName == "Frame" and main.Visible == false)
            assert(main.Size == UDim2.new(0, 500, 0, 475), tostring(main.Size))
            local color = main.BackgroundColor3
            assert(math.abs(color.R - 0.25) < 1e-6 and math.abs(color.G - 0.5) < 1e-6 and math.abs(color.B - 0.75) < 1e-6, tostring(color))
            assert(main.Title.Text == "Rayfield" and main.Title.TextSize == 14)
            assert(main.UICorner.CornerRadius == UDim.new(0, 9), tostring(main.UICorner.CornerRadius))
            return gui
        end

        -- Called where it cannot yield, it waits for the download.
        local first = check(game:GetObjects("rbxassetid://10804731440"))
        local second = check(GetObjects("https://www.roblox.com/asset/?id=10804731440"))
        assert(first ~= second, "each call builds new objects")

        -- In a script's thread it yields until the download has finished.
        yielded_done = false
        task.spawn(function()
            check(game:GetObjects("rbxassetid://10804731440"))
            yielded_done = true
        end)
        -- It has not blocked this VM for the download: the thread is waiting.
        assert(yielded_done == false, "a script's thread yields while the model downloads")

        -- A binary model file in the workspace loads the same way.
        writefile("models/interface.rbxm", model_bytes)
        check(GetObjects("models/interface.rbxm"))
        check(game:GetObjects(getcustomasset("models/interface.rbxm")))

        -- An asset Roblox does not deliver is an error, not an empty list.
        local ok, message = pcall(game.GetObjects, game, "rbxassetid://5")
        assert(not ok and string.find(tostring(message), "rbxassetid://5 could not be downloaded", 1, true), tostring(message))
        assert(not pcall(game.GetObjects, workspace, "rbxassetid://10804731440"))
        assert(isexecutorclosure(GetObjects) and isexecutorclosure(game.GetObjects))
        assert(debug.info(game.GetObjects, "s") == "[C]" and debug.info(GetObjects, "n") == "GetObjects")
    "#,
    )
    .exec()
    .unwrap();
    let done = |lua: &Lua| lua.globals().get::<bool>("yielded_done").unwrap();
    for i in 0..500u64 {
        if done(&lua) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
        let report = super::super::scheduler::step(
            &lua,
            &scheduler,
            Instant::now() + Duration::from_millis(i * 20),
            Duration::from_millis(100),
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }
    assert!(done(&lua), "the yielding call never finished");
    super::super::host_io_bindings::close(&lua);
}

// A binary model file states its own sizes, and a script can hand GetObjects
// any bytes through writefile. A file that is cut short, or that asks for
// billions of instances, is an error the script can catch; the reader must
// not be left to reserve memory for it or to assert on it.
#[test]
fn getobjects_refuses_a_damaged_binary_model_file() {
    use ::rbx_dom_weak::{InstanceBuilder, WeakDom};

    let dom = WeakDom::new(
        InstanceBuilder::new("Folder").with_child(
            InstanceBuilder::new("ScreenGui")
                .with_name("Interface")
                .with_child(InstanceBuilder::new("Frame").with_name("Main").with_property("Visible", false)),
        ),
    );
    let mut model = Vec::new();
    ::rbx_binary::to_writer(&mut model, &dom, dom.root().children()).unwrap();
    assert!(model.starts_with(b"<roblox!") && model.len() > 64);

    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({
                "version": 1,
                "sequence": 1,
                "services": { "Workspace": "ws" },
                "nodes": [
                    { "id": "game", "class_name": "DataModel", "name": "Game", "parent": null, "properties": {} },
                    { "id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {} }
                ]
            }),
            None,
        )
        .unwrap(),
    ));
    let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &scheduler).unwrap();
    super::super::install_bindings(&lua, &world).unwrap();
    let load: Function = lua
        .load(
            r#"
            return function(bytes)
                writefile("models/file.rbxm", bytes)
                local ok, result = pcall(GetObjects, "models/file.rbxm")
                if ok then
                    return "loaded " .. #result .. " " .. result[1].Name
                end
                return tostring(result)
            end
        "#,
        )
        .eval()
        .unwrap();
    let outcome = |bytes: &[u8]| load.call::<String>(lua.create_string(bytes).unwrap()).unwrap();

    assert_eq!(outcome(&model), "loaded 1 Interface");

    // Cut short anywhere, the file is refused.
    for cut in 8..model.len() {
        let message = outcome(&model[..cut]);
        assert!(message.contains("GetObjects: the model file does not parse"), "cut at {cut}: {message}");
    }

    // A header that asks the reader to reserve room for billions of instances
    // (bytes 20..24), or of classes (bytes 16..20).
    for field in [16, 20] {
        let mut claims = model.clone();
        claims[field..field + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let message = outcome(&claims);
        assert!(message.contains("more than 50000 instances"), "{message}");
    }

    // The first chunk (its header is at byte 32: name, compressed length,
    // length) states a length the file does not hold, or one its data does
    // not unpack to.
    let mut huge = model.clone();
    huge[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    let message = outcome(&huge);
    assert!(message.contains("GetObjects: the model file"), "{message}");
    let mut longer = model.clone();
    let stated = u32::from_le_bytes(model[40..44].try_into().unwrap());
    longer[40..44].copy_from_slice(&(stated + 1).to_le_bytes());
    let message = outcome(&longer);
    assert!(message.contains("GetObjects: the model file does not parse"), "{message}");
    let mut tiny = model.clone();
    tiny[36..40].copy_from_slice(&2u32.to_le_bytes());
    let message = outcome(&tiny);
    assert!(message.contains("GetObjects: the model file does not parse"), "{message}");

    // The file itself still loads after all of that.
    assert_eq!(outcome(&model), "loaded 1 Interface");
    super::super::host_io_bindings::close(&lua);
}

// ---------------------------------------------------------------------------
// Binary model files, checked before the reader sees them (`binary_model`).
// ---------------------------------------------------------------------------

/// Two models byte for byte as Roblox served them (tests/fixtures/models).
const REAL_MODELS: [(&str, &[u8]); 2] = [
    (
        "loaded 1 KeyframeSequence Test 10",
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/models/roblox-animation-182393478.rbxm")),
    ),
    (
        "loaded 1 KeyframeSequence tool 12",
        include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/models/roblox-animation-507768375.rbxm")),
    ),
];

fn model_limits() -> super::super::binary_model::Limits {
    super::super::binary_model::Limits {
        nodes: rbx_xml::MAX_XML_NODES,
        bytes: rbx_xml::MAX_XML_BYTES,
        values: MAX_MODEL_VALUES,
        depth: rbx_xml::MAX_XML_DEPTH,
    }
}

/// How often the binary model reader panicked on this test's thread.
fn model_reader_panics() -> usize {
    MODEL_READER_PANICS.with(|panics| panics.get())
}

/// A VM with GetObjects, and a function that writes the bytes it is given to
/// a model file and answers what GetObjects made of it: "loaded", the number
/// of roots, then the first root's class, name and number of descendants, or
/// the error a script would catch.
fn model_loading_vm() -> (Lua, WorldRef, super::super::scheduler::SchedulerRef, Function) {
    let lua = Lua::new();
    let world = Rc::new(RefCell::new(
        World::from_snapshot(
            &json!({
                "version": 1,
                "sequence": 1,
                "services": { "Workspace": "ws" },
                "nodes": [
                    { "id": "game", "class_name": "DataModel", "name": "Game", "parent": null, "properties": {} },
                    { "id": "ws", "class_name": "Workspace", "name": "Workspace", "parent": "game", "properties": {} }
                ]
            }),
            None,
        )
        .unwrap(),
    ));
    let scheduler = Rc::new(RefCell::new(super::super::scheduler::Scheduler::new()));
    super::super::scheduler::install(&lua, &scheduler).unwrap();
    super::super::install_bindings(&lua, &world).unwrap();
    let load: Function = lua
        .load(
            r#"
            return function(bytes)
                writefile("models/file.rbxm", bytes)
                local ok, result = pcall(GetObjects, "models/file.rbxm")
                if not ok then
                    return tostring(result)
                end
                local first = result[1]
                local text = "loaded " .. #result
                if first then
                    text ..= " " .. first.ClassName .. " " .. first.Name .. " " .. #first:GetDescendants()
                end
                for _, object in result do
                    object:Destroy()
                end
                return text
            end
        "#,
        )
        .eval()
        .unwrap();
    (lua, world, scheduler, load)
}

// What a model file is made of, for building ones that are wrong in one way.
mod model_parts {
    pub fn file(classes: u32, instances: u32, chunks: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"<roblox!\x89\xff\x0d\x0a\x1a\x0a\x00\x00".to_vec();
        out.extend_from_slice(&classes.to_le_bytes());
        out.extend_from_slice(&instances.to_le_bytes());
        out.extend_from_slice(&[0; 8]);
        for chunk in chunks {
            out.extend_from_slice(chunk);
        }
        out.extend_from_slice(&chunk(b"END\0", b"</roblox>"));
        out
    }

    /// A chunk that is not compressed.
    pub fn chunk(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
        stored(name, 0, data.len() as u32, 0, data)
    }

    /// A chunk with every word of its header as given.
    pub fn stored(name: &[u8; 4], packed: u32, length: u32, reserved: u32, data: &[u8]) -> Vec<u8> {
        let mut out = name.to_vec();
        for word in [packed, length, reserved] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(data);
        out
    }

    pub fn word(value: u32) -> Vec<u8> {
        value.to_le_bytes().to_vec()
    }

    /// A string: its length, then its bytes.
    pub fn text(bytes: &[u8]) -> Vec<u8> {
        [&word(bytes.len() as u32)[..], bytes].concat()
    }

    /// 32-bit numbers as a chunk stores them: sign in the lowest bit, then the
    /// first byte of each, the second of each, and so on.
    pub fn interleaved(values: &[i32]) -> Vec<u8> {
        let stored: Vec<[u8; 4]> = values.iter().map(|value| ((value << 1) ^ (value >> 31)).to_be_bytes()).collect();
        (0..4).flat_map(|byte| stored.iter().map(move |value| value[byte])).collect()
    }

    /// Referents, each stored as the difference from the one before.
    pub fn referents(ids: &[i32]) -> Vec<u8> {
        let mut last = 0;
        let steps: Vec<i32> = ids
            .iter()
            .map(|id| {
                let step = id.wrapping_sub(last);
                last = *id;
                step
            })
            .collect();
        interleaved(&steps)
    }

    /// The instances of one class, stating `count` of them.
    pub fn inst_stating(number: u32, class: &str, count: u32, ids: &[i32]) -> Vec<u8> {
        chunk(b"INST", &[&word(number)[..], &text(class.as_bytes()), &[0], &word(count), &referents(ids)].concat())
    }

    pub fn inst(number: u32, class: &str, ids: &[i32]) -> Vec<u8> {
        inst_stating(number, class, ids.len() as u32, ids)
    }

    /// One property of a class: its name, the type of its values, the values.
    pub fn prop(number: u32, name: &str, kind: u8, values: &[u8]) -> Vec<u8> {
        chunk(b"PROP", &[&word(number)[..], &text(name.as_bytes()), &[kind], values].concat())
    }

    /// Parent links (child, parent), stating `count` of them. -1 is the root.
    pub fn prnt_stating(count: u32, links: &[(i32, i32)]) -> Vec<u8> {
        let children: Vec<i32> = links.iter().map(|link| link.0).collect();
        let parents: Vec<i32> = links.iter().map(|link| link.1).collect();
        chunk(b"PRNT", &[&[0][..], &word(count), &referents(&children), &referents(&parents)].concat())
    }

    pub fn prnt(links: &[(i32, i32)]) -> Vec<u8> {
        prnt_stating(links.len() as u32, links)
    }
}

#[test]
fn getobjects_reads_model_files_as_roblox_delivers_them() {
    let (lua, _world, _scheduler, load) = model_loading_vm();
    for (expected, model) in REAL_MODELS {
        let loaded: String = load.call(lua.create_string(model).unwrap()).unwrap();
        assert_eq!(loaded, expected);
        // What the reader is given is the same model with every chunk
        // unpacked: it reads to the same XML as the file Roblox served.
        let unpacked = super::super::binary_model::unpacked(model, &model_limits()).unwrap();
        assert!(unpacked.len() > model.len());
        assert_eq!(binary_model_xml(&unpacked).unwrap(), binary_model_xml(model).unwrap());
    }
    assert_eq!(model_reader_panics(), 0);
    super::super::host_io_bindings::close(&lua);
}

/// Every copy of `model` cut short, and every copy with one bit changed
/// (every `step`th bit), through the check, the reader and the conversion.
/// Each is either read or refused with an error; the answer is (read, refused).
fn damaged_copies(model: &[u8], step: usize) -> (usize, usize) {
    let (mut read, mut refused) = (0, 0);
    let mut attempt = |what: &str, at: usize, bytes: &[u8]| match model_xml(bytes) {
        Ok(_) => read += 1,
        Err(error) => {
            let message = error.to_string();
            assert!(message.contains("GetObjects: the model file"), "{what} {at}: {message}");
            refused += 1;
        }
    };
    for cut in 8..model.len() {
        attempt("cut at byte", cut, &model[..cut]);
    }
    let mut changed = model.to_vec();
    for bit in (64..model.len() * 8).step_by(step) {
        changed[bit / 8] ^= 1 << (bit % 8);
        attempt("changed bit", bit, &changed);
        changed[bit / 8] ^= 1 << (bit % 8);
    }
    (read, refused)
}

// A script can hand GetObjects any bytes: a real model cut short anywhere, or
// with one bit changed, is read or refused with an error the script can
// catch. The reader never panics on it, whether the damage is in the file as
// Roblox packed it or in the chunks themselves.
//
// This changes a few thousand bits, spread over every part of both files. The
// test after it changes every bit: 101,836 damaged copies on 25 Dec 2026,
// each read or refused, none of which made the reader panic.
#[test]
fn a_real_model_file_cut_short_or_changed_by_one_bit_never_stops_the_reader() {
    let (lua, _world, _scheduler, load) = model_loading_vm();
    // Every how-manieth bit changes, in the file as served and unpacked.
    for ((expected, model), (packed_step, unpacked_step)) in REAL_MODELS.into_iter().zip([(5, 3), (29, 29)]) {
        let unpacked = super::super::binary_model::unpacked(model, &model_limits()).unwrap();
        for (form, step) in [(model, packed_step), (&unpacked[..], unpacked_step)] {
            let (read, refused) = damaged_copies(form, step);
            // Cut short, a file is never read: the END chunk is its last.
            assert!(refused >= form.len() - 8, "{refused}");
            assert!(read > 0, "no changed copy was read: the reader was not exercised");
        }
        // Through GetObjects itself, as a script calls it.
        let mut changed = model.to_vec();
        for at in (8..model.len()).step_by(41) {
            changed[at] ^= 0x10;
            let answer: String = load.call(lua.create_string(&changed).unwrap()).unwrap();
            // Read, or an error the script caught: either way it answered.
            assert!(!answer.is_empty(), "byte {at}");
            changed[at] ^= 0x10;
            let cut: String = load.call(lua.create_string(&model[..at]).unwrap()).unwrap();
            assert!(cut.contains("GetObjects: the model file does not parse"), "cut at {at}: {cut}");
        }
        // And the file itself still loads after all of that.
        assert_eq!(load.call::<String>(lua.create_string(model).unwrap()).unwrap(), expected);
    }
    assert_eq!(model_reader_panics(), 0, "the reader panicked on a file that had been checked");
    super::super::host_io_bindings::close(&lua);
}

// The same, over every bit of both files, with nothing left out: through the
// check, the reader and the conversion, and then through GetObjects itself,
// so that the loader behind it reads everything the reader let through. The
// XML model of the animation fixtures goes the same way, for the loader's
// own parser. A quarter of an hour in a test build: `cargo test --lib
// every_bit_of_the_real_model_files -- --ignored --nocapture`.
#[test]
#[ignore = "every bit of the real model files; takes a quarter of an hour"]
fn every_bit_of_the_real_model_files_can_change_without_stopping_the_reader() {
    let mut vm = model_loading_vm();
    let mut loads = 0;
    // What GetObjects makes of these bytes. The VM is replaced now and then:
    // a world keeps the instances it made until its collector has run, and
    // nothing runs it here.
    let mut getobjects = |bytes: &[u8]| -> String {
        if loads == 2000 {
            super::super::host_io_bindings::close(&vm.0);
            vm = model_loading_vm();
            loads = 0;
        }
        loads += 1;
        vm.3.call(vm.0.create_string(bytes).unwrap()).unwrap()
    };
    // Every copy of `whole` with one bit changed from `first` on: (loaded,
    // answered with an error the script caught).
    let mut every_bit = |whole: &[u8], first: usize| {
        let (mut loaded, mut answered) = (0, 0);
        let mut changed = whole.to_vec();
        for bit in first..whole.len() * 8 {
            changed[bit / 8] ^= 1 << (bit % 8);
            let answer = getobjects(&changed);
            changed[bit / 8] ^= 1 << (bit % 8);
            if answer.starts_with("loaded ") {
                loaded += 1;
            } else {
                assert!(!answer.is_empty(), "bit {bit}");
                answered += 1;
            }
        }
        for cut in 0..whole.len() {
            assert!(!getobjects(&whole[..cut]).is_empty(), "cut at {cut}");
        }
        (loaded, answered)
    };
    for (_, model) in REAL_MODELS {
        let unpacked = super::super::binary_model::unpacked(model, &model_limits()).unwrap();
        for form in [model, &unpacked[..]] {
            let (read, refused) = damaged_copies(form, 1);
            println!("{} bytes: {read} damaged copies read, {refused} refused", form.len());
            let (loaded, answered) = every_bit(form, 64);
            println!("{} bytes through GetObjects: {loaded} loaded, {answered} answered with an error", form.len());
            // The loader is handed only what the reader read.
            assert!(loaded <= read, "{} bytes: {loaded} loaded, {read} read", form.len());
        }
    }
    let xml: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/fixtures/animations/two-keyframes.rbxmx"));
    let (loaded, answered) = every_bit(xml, 0);
    println!("{} bytes of XML through GetObjects: {loaded} loaded, {answered} answered with an error", xml.len());
    for (expected, model) in REAL_MODELS {
        assert_eq!(getobjects(model), expected);
    }
    assert!(getobjects(xml).starts_with("loaded 1 "));
    assert_eq!(model_reader_panics(), 0);
}

// What a model file says about itself, contradicted in one way at a time.
// Each of these made the reader reserve memory for a number the file only
// stated (which ends the program where the memory cannot be had), or assert,
// index or unwrap. Each is now refused before the reader sees it.
#[test]
fn a_model_file_that_contradicts_itself_is_refused_before_the_reader_sees_it() {
    use super::super::binary_model::{unpacked, Fault, Limits};
    use model_parts::*;

    let folder = || inst(0, "Folder", &[0]);
    let name = || prop(0, "Name", 0x01, &text(b"One"));
    let root = || prnt(&[(0, -1)]);
    let huge = u32::MAX;
    // A property of the one Folder, of this type and with these bytes.
    let with = |property: &str, kind: u8, values: &[u8]| file(1, 1, &[folder(), name(), prop(0, property, kind, values), root()]);
    // An attributes value: one entry named "k", of this type and these bytes.
    let attribute = |kind: u8, value: &[u8]| {
        let entry = [&word(1)[..], &text(b"k"), &[kind], value].concat();
        with("AttributesSerialize", 0x01, &text(&entry))
    };
    let lz4_of_three = [0x30, b'a', b'b', b'c'];
    let zstd_of_nine = zstd::bulk::compress(b"</roblox>", 0).unwrap();

    let damaged: Vec<(&str, Vec<u8>)> = vec![
        ("a chunk's reserved word is not zero", file(1, 1, &[folder(), stored(b"PROP", 0, 0, 7, b""), root()])),
        ("a chunk unpacks to fewer bytes than it states", file(1, 1, &[folder(), stored(b"JUNK", 4, 4, 0, &lz4_of_three), root()])),
        ("a chunk unpacks to more bytes than it states", file(1, 1, &[folder(), stored(b"JUNK", 4, 2, 0, &lz4_of_three), root()])),
        ("a Zstandard chunk states one byte too many", file(1, 1, &[folder(), stored(b"JUNK", zstd_of_nine.len() as u32, 10, 0, &zstd_of_nine), root()])),
        ("a packed chunk of two bytes", file(1, 1, &[folder(), stored(b"JUNK", 2, 1, 0, &[0x10, b'a']), root()])),
        ("metadata: four thousand million entries", file(1, 1, &[chunk(b"META", &word(huge)), folder(), root()])),
        ("metadata: more entries than any file has", file(1, 1, &[chunk(b"META", &[&word(5000)[..], &vec![0; 40_000]].concat()), folder(), root()])),
        ("shared strings: one whose length is not there", file(1, 1, &[chunk(b"SSTR", &[&word(0)[..], &word(1), &[0; 16], &word(huge)].concat()), folder(), root()])),
        ("instances: more stated than the chunk holds", file(1, 1, &[inst_stating(0, "Folder", 9, &[0]), root()])),
        ("instances: a class name longer than the chunk", file(1, 1, &[chunk(b"INST", &[&word(0)[..], &word(huge), b"Folder"].concat()), root()])),
        ("instances: the same referent twice", file(1, 2, &[inst(0, "Folder", &[4, 4]), prnt(&[(4, -1)])])),
        ("instances: the same class number twice", file(2, 2, &[inst(0, "Folder", &[0]), inst(0, "Model", &[1]), root()])),
        ("instances: referents that add up past 32 bits", file(1, 2, &[chunk(b"INST", &[&word(0)[..], &text(b"Folder"), &[0], &word(2), &interleaved(&[i32::MAX, i32::MAX])].concat())])),
        ("a name longer than the chunk", file(1, 1, &[folder(), prop(0, "Name", 0x01, &[&word(huge)[..], b"One"].concat()), root()])),
        ("a string longer than the chunk", with("Text", 0x01, &[&word(4096)[..], b"short"].concat())),
        ("a number sequence of four thousand million keypoints", with("Curve", 0x15, &word(huge))),
        ("a colour sequence of four thousand million keypoints", with("Ramp", 0x16, &word(huge))),
        ("a font whose family is longer than the chunk", with("FontFace", 0x20, &word(huge))),
        ("a reference that adds up past 32 bits", file(1, 2, &[inst(0, "Folder", &[0, 1]), prop(0, "Link", 0x13, &interleaved(&[i32::MAX, i32::MAX])), root()])),
        ("content: nothing after the objects", with("Picture", 0x22, &[&interleaved(&[0])[..], &word(0), &word(0)].concat())),
        ("content: a URI is used and none is there", with("Picture", 0x22, &[&interleaved(&[1])[..], &word(0), &word(0), &word(0)].concat())),
        ("content: an object is used and none is there", with("Picture", 0x22, &[&interleaved(&[2])[..], &word(0), &word(0), &word(0)].concat())),
        ("content: four thousand million URIs", with("Picture", 0x22, &[&interleaved(&[0])[..], &word(huge)].concat())),
        ("content: four thousand million objects", with("Picture", 0x22, &[&interleaved(&[0])[..], &word(0), &word(huge)].concat())),
        ("content: four thousand million entries in the last list", with("Picture", 0x22, &[&interleaved(&[0])[..], &word(0), &word(0), &word(huge)].concat())),
        ("parents: a parent no chunk declared", file(1, 1, &[folder(), name(), prnt(&[(0, 77)])])),
        ("parents: the same child twice", file(1, 1, &[folder(), name(), prnt(&[(0, -1), (0, -1)])])),
        ("parents: a child no chunk declared", file(1, 1, &[folder(), name(), prnt(&[(0, -1), (5, 0)])])),
        ("parents: more links stated than the chunk holds", file(1, 1, &[folder(), name(), prnt_stating(huge, &[(0, -1)])])),
        ("parents: referents that add up past 32 bits", file(1, 1, &[folder(), chunk(b"PRNT", &[&[0][..], &word(2), &interleaved(&[i32::MAX, i32::MAX]), &interleaved(&[-1, 0])].concat())])),
        ("attributes: a name of four thousand million bytes", with("AttributesSerialize", 0x01, &text(&[&word(1)[..], &word(huge), b"k"].concat()))),
        ("attributes: a string of four thousand million bytes", attribute(0x02, &word(huge))),
        ("attributes: a number sequence of four thousand million keypoints", attribute(0x17, &word(huge))),
        ("attributes: a colour sequence of four thousand million keypoints", attribute(0x19, &word(huge))),
        ("attributes: a font whose family is four thousand million bytes", attribute(0x21, &[&[0; 3][..], &word(huge)].concat())),
        ("attributes: an enum whose name is four thousand million bytes", attribute(0x15, &word(huge))),
        ("attributes of a style rule", file(1, 1, &[inst(0, "StyleRule", &[0]), prop(0, "PropertiesSerialize", 0x01, &text(&[&word(1)[..], &word(huge)].concat())), root()])),
        ("no END chunk", file(1, 1, &[folder(), name(), root()])[..32 + folder().len() + name().len() + root().len()].to_vec()),
    ];
    let (lua, _world, _scheduler, load) = model_loading_vm();
    let limits = model_limits();
    for (what, model) in &damaged {
        assert_eq!(unpacked(model, &limits), Err(Fault::Damaged), "{what}");
        let answer: String = load.call(lua.create_string(model).unwrap()).unwrap();
        assert!(answer.contains("GetObjects: the model file does not parse: it is cut short or damaged"), "{what}: {answer}");
    }

    // More than the model may hold, whatever the file's own header says.
    let crowd: Vec<i32> = (0..40_000).collect();
    let too_many = [
        ("the header states four thousand million instances", file(1, huge, &[folder(), root()])),
        ("the header states four thousand million classes", file(huge, 1, &[folder(), root()])),
        ("one chunk states four thousand million instances", file(1, 1, &[inst_stating(0, "Folder", huge, &[0]), root()])),
        ("two chunks hold more instances than a model may", file(2, 2, &[inst(0, "Folder", &crowd), inst(1, "Model", &crowd.iter().map(|id| id + 40_000).collect::<Vec<_>>())])),
    ];
    for (what, model) in &too_many {
        assert_eq!(unpacked(model, &limits), Err(Fault::TooManyInstances), "{what}");
        let answer: String = load.call(lua.create_string(model).unwrap()).unwrap();
        assert!(answer.contains("GetObjects: the model file holds more than 50000 instances"), "{what}: {answer}");
    }
    // A chunk that states more unpacked bytes than a model may hold: a few
    // packed bytes can state anything.
    let bomb = file(1, 1, &[stored(b"JUNK", 4, 200 * 1024 * 1024, 0, &lz4_of_three), folder(), root()]);
    assert_eq!(unpacked(&bomb, &limits), Err(Fault::TooLarge));
    let answer: String = load.call(lua.create_string(&bomb).unwrap()).unwrap();
    assert!(answer.contains("GetObjects: the model file is larger than 96 MiB unpacked"), "{answer}");
    // Instances inside one another. What the reader builds is written out by
    // code that calls itself once for every level: fifty thousand levels
    // overflowed the stack of the thread scripts run on, and ended the
    // session worker. A chain is refused beyond the depth the loader takes,
    // and so is a ring of instances that are each other's parents.
    let chain = |length: i32| {
        let ids: Vec<i32> = (0..length).collect();
        let links: Vec<(i32, i32)> = ids.iter().map(|id| (*id, id - 1)).collect();
        file(1, length as u32, &[inst(0, "Folder", &ids), prnt(&links)])
    };
    let ring = file(1, 3, &[inst(0, "Folder", &[0, 1, 2]), prnt(&[(0, -1), (1, 2), (2, 1)])]);
    for (what, model) in [("a chain of 257", chain(257)), ("a chain as long as a model may be large", chain(50_000)), ("a ring", ring)] {
        assert_eq!(unpacked(&model, &limits), Err(Fault::TooDeep), "{what}");
        let answer: String = load.call(lua.create_string(&model).unwrap()).unwrap();
        assert!(answer.contains("GetObjects: the model file nests instances more than 256 deep"), "{what}: {answer}");
    }
    assert!(unpacked(&chain(256), &limits).is_ok());
    assert_eq!(unpacked(&chain(256), &Limits { depth: 255, ..limits }), Err(Fault::TooDeep));
    let nested: String = load.call(lua.create_string(chain(200)).unwrap()).unwrap();
    assert_eq!(nested, "loaded 1 Folder Folder 199");
    // Property values: each property holds one for every instance of its
    // class, so a small file can state a great many.
    let three = file(1, 3, &[
        inst(0, "Folder", &[0, 1, 2]),
        prop(0, "A", 0x02, &[1, 0, 1]),
        prop(0, "B", 0x02, &[0, 0, 1]),
        prnt(&[(0, -1), (1, 0), (2, 0)]),
    ]);
    assert!(unpacked(&three, &limits).is_ok());
    assert_eq!(unpacked(&three, &Limits { values: 5, ..limits }), Err(Fault::TooManyValues));
    assert_eq!(unpacked(&three, &Limits { values: 6, ..limits }).map(|_| ()), Ok(()));
    assert_eq!(unpacked(&three, &Limits { nodes: 2, ..limits }), Err(Fault::TooManyInstances));
    assert_eq!(unpacked(&three, &Limits { bytes: 40, ..limits }), Err(Fault::TooLarge));

    assert_eq!(model_reader_panics(), 0);
    super::super::host_io_bindings::close(&lua);
}

// The check refuses what would hurt, and nothing else: these files are unusual
// or wrong in ways the reader handles itself, and they are read (or answered
// with the reader's own error) exactly as before.
#[test]
fn a_model_file_that_is_only_unusual_is_still_read() {
    use super::super::binary_model::unpacked;
    use model_parts::*;

    let folder = || inst(0, "Folder", &[0]);
    let name = || prop(0, "Name", 0x01, &text(b"One"));
    let root = || prnt(&[(0, -1)]);
    let with = |chunks: Vec<Vec<u8>>| file(1, 1, &[vec![folder(), name()], chunks, vec![root()]].concat());
    let zstd_name = {
        let data = [&word(0)[..], &text(b"Name"), &[0x01], &text(b"Packed")].concat();
        let packed = zstd::bulk::compress(&data, 0).unwrap();
        stored(b"PROP", packed.len() as u32, data.len() as u32, 0, &packed)
    };
    // "abcabcabcabcabc" as LZ4: three literals, a match of seven bytes that
    // starts three back and so runs into what it is writing, then five
    // literals to end the block.
    let lz4_overlap = [0x33, b'a', b'b', b'c', 3, 0, 0x50, b'b', b'c', b'a', b'b', b'c'];
    let mut trailing = with(vec![]);
    trailing.extend_from_slice(b"anything at all after the END chunk");
    let read: Vec<(&str, Vec<u8>, &str)> = vec![
        ("the plain file", with(vec![]), "loaded 1 Folder One 0"),
        ("a Zstandard chunk", file(1, 1, &[folder(), zstd_name, root()]), "loaded 1 Folder Packed 0"),
        ("an LZ4 chunk whose match overlaps itself", with(vec![stored(b"JUNK", 12, 15, 0, &lz4_overlap)]), "loaded 1 Folder One 0"),
        ("a chunk the reader does not know", with(vec![chunk(b"WHAT", b"\xff\xff\xff\xff\xff\xff\xff\xff")]), "loaded 1 Folder One 0"),
        ("bytes after the END chunk", trailing, "loaded 1 Folder One 0"),
        ("a property with no type", with(vec![chunk(b"PROP", &[&word(0)[..], &text(b"Later")].concat())]), "loaded 1 Folder One 0"),
        ("a property of a type the reader does not know", with(vec![prop(0, "Later", 0x7f, &word(u32::MAX))]), "loaded 1 Folder One 0"),
        ("metadata", file(1, 1, &[chunk(b"META", &[&word(1)[..], &text(b"ExplicitAutoJoints"), &text(b"true")].concat()), folder(), name(), root()]), "loaded 1 Folder One 0"),
        // Content that is an object in the file: the XML writer stops the
        // program on it. It becomes no content and the model loads.
        ("content that is an object in the file", with(vec![prop(0, "Picture", 0x22, &[&interleaved(&[2])[..], &word(0), &word(1), &referents(&[0]), &word(0)].concat())]), "loaded 1 Folder One 0"),
        ("content that is a URI", with(vec![prop(0, "Picture", 0x22, &[&interleaved(&[1])[..], &word(1), &text(b"rbxassetid://1"), &word(0), &word(0)].concat())]), "loaded 1 Folder One 0"),
        // Attributes whose last value is cut short by a few bytes: their own
        // reader gives up and the value is kept as plain bytes, as before.
        ("attributes cut short", with(vec![prop(0, "AttributesSerialize", 0x01, &text(&[&word(1)[..], &text(b"k"), &[0x02], &word(9), b"short"].concat()))]), "loaded 1 Folder One 0"),
        ("attributes that are whole", with(vec![prop(0, "AttributesSerialize", 0x01, &text(&[&word(2)[..], &text(b"k"), &[0x02], &text(b"value"), &text(b"n"), &[0x06], &[0; 8]].concat()))]), "loaded 1 Folder One 0"),
        ("a number sequence", with(vec![prop(0, "Curve", 0x15, &[&word(2)[..], &[0; 24]].concat())]), "loaded 1 Folder One 0"),
        ("an instance with no parent link", file(1, 1, &[folder(), name()]), "loaded 0"),
    ];
    let (lua, _world, _scheduler, load) = model_loading_vm();
    for (what, model, expected) in &read {
        assert!(unpacked(model, &model_limits()).is_ok(), "{what}");
        let answer: String = load.call(lua.create_string(model).unwrap()).unwrap();
        assert_eq!(&answer, expected, "{what}");
    }
    // Wrong in ways the reader answers itself, in its own words.
    let own_words = [
        (file(1, 1, &[folder(), prop(9, "Name", 0x01, &text(b"One")), root()]), "File referred to type ID 9, which was not declared"),
        (file(1, 1, &[folder(), name(), chunk(b"PRNT", &[9, 0, 0, 0, 0])]), "Unknown version 9 for chunk PRNT"),
        (with(vec![prop(0, "Archivable", 0x03, &interleaved(&[1]))]), "Type mismatch"),
        (with(vec![prop(0, "Picture", 0x22, &[&interleaved(&[5])[..], &word(0), &word(0), &word(0)].concat())]), "'Content' type 5 is not implemented"),
    ];
    for (model, words) in &own_words {
        assert!(unpacked(model, &model_limits()).is_ok(), "{words}");
        let answer: String = load.call(lua.create_string(model).unwrap()).unwrap();
        assert!(answer.contains("GetObjects: the model file does not parse:") && answer.contains(words), "{words}: {answer}");
    }
    assert_eq!(model_reader_panics(), 0);
    super::super::host_io_bindings::close(&lua);
}

/// Check a folder of model files as Roblox served them, such as the asset
/// cache: `ROVE_MODEL_CORPUS=~/.cache/rove/assets cargo test --lib
/// a_folder_of_real_model_files -- --ignored --nocapture`. Every binary model
/// in it must pass the check and convert to the same XML as the reader makes
/// of the file unchecked. One that is over a limit (instances, size, depth)
/// is counted and named; the loader refuses those as well.
#[test]
#[ignore = "reads a folder of real model files named by ROVE_MODEL_CORPUS"]
fn a_folder_of_real_model_files_reads_the_same_checked_as_unchecked() {
    let folder = std::env::var("ROVE_MODEL_CORPUS").expect("ROVE_MODEL_CORPUS");
    let (mut binary, mut same, mut other, mut neither, mut over) = (0, 0, 0, 0, 0);
    let mut refused = Vec::new();
    for entry in std::fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        let Ok(bytes) = std::fs::read(&path) else { continue };
        if !bytes.starts_with(b"<roblox!") {
            other += 1;
            continue;
        }
        binary += 1;
        let unchecked = std::panic::catch_unwind(|| binary_model_xml(&bytes)).unwrap_or_else(|_| Err("the reader panicked".into()));
        match (model_xml(&bytes), unchecked) {
            (Ok(checked), Ok(unchecked)) => {
                assert!(checked[..] == unchecked[..], "{} converts differently once checked", path.display());
                same += 1;
            }
            (Err(error), Err(reason)) => {
                println!("{}: read by neither ({error}; unchecked: {reason})", path.display());
                neither += 1;
            }
            (Ok(_), Err(reason)) => println!("{}: read only when checked ({reason})", path.display()),
            (Err(error), Ok(_)) if error.to_string().contains("does not parse") => {
                refused.push(format!("{}: {error}", path.display()));
            }
            (Err(error), Ok(_)) => {
                println!("{}: over a limit ({error})", path.display());
                over += 1;
            }
        }
    }
    println!(
        "{binary} binary models: {same} read the same, {neither} read by neither, {over} over a limit, {} refused as damaged; {other} other files",
        refused.len()
    );
    assert!(refused.is_empty(), "{refused:#?}");
    assert_eq!(model_reader_panics(), 0);
}
