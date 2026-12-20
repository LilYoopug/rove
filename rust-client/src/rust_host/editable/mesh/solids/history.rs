use super::*;

struct Source {
    class: String,
    name: String,
    pose: CFrameValue,
    size: V,
    properties: serde_json::Map<String, Json>,
    attributes: serde_json::Map<String, Json>,
    tags: Vec<String>,
    // Keep nested geometry alive, not the source instance.
    _asset: Option<Object>,
}

pub(in crate::rust_host::editable::mesh) struct History {
    sources: Vec<Source>,
    depth: usize,
    registry: Weak<Registry>,
    charged: Cell<bool>,
    pub(in crate::rust_host::editable::mesh) bytes: usize,
}

impl Drop for History {
    fn drop(&mut self) {
        if self.charged.get() {
            if let Some(registry) = self.registry.upgrade() {
                registry.used.set(registry.used.get() - self.bytes);
            }
        }
    }
}

fn asset(ctx: &WorldRef, id: &str) -> Option<Object> {
    let content = world::stored_property(ctx, id, "MeshContent")?;
    ctx.borrow().assets.find(object_id(&content)?)
}

fn read(object: &Object) -> Option<Rc<History>> {
    Mesh(object.clone())
        .read(|g| Ok(g.history.clone()))
        .ok()
        .flatten()
}

impl History {
    // Reserve only once the first piece has actually baked. Each additional
    // piece (or mesh copy) holds the same Rc, not a copy of the source data.
    fn reserve(&self) -> bool {
        if self.charged.get() {
            return true;
        }
        let Some(registry) = self.registry.upgrade() else { return false };
        let used = registry.used.get();
        if self.bytes > LIMIT - used {
            return false;
        }
        registry.used.set(used + self.bytes);
        self.charged.set(true);
        true
    }

    pub(super) fn capture(ctx: &WorldRef, inputs: &[Input]) -> Option<Rc<Self>> {
        let mut sources = Vec::with_capacity(inputs.len());
        let mut bytes = 0;
        let mut depth = 1;
        for input in inputs {
            let id = &input.id;
            let class = ctx.borrow().nodes.class_name(id)?.to_owned();
            let name = ctx.borrow().nodes.header_name(id)?.into_owned();
            let tags = crate::rust_host::services::read_tags(ctx, id).ok()?;
            let attributes: serde_json::Map<String, Json> = ctx
                .borrow()
                .nodes
                .get(id)?
                .attributes
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let mut properties = fields(ctx, id);
            for key in [
                "Shape",
                "PivotOffset",
                "CollisionFidelity",
                "RenderFidelity",
                "FluidFidelity",
                "MeshContent",
                "MeshSize",
                "InitialSize",
                "VertexCount",
                "CollisionGeometry",
                "__MeshCovariance",
                "__AeroGeometry",
                "__AeroHull",
                "__EditableMeshCenter",
                "__SolidOrigin",
                "UnscaledVolume",
                "UnscaledCofm",
                "UsePartColor",
            ] {
                if let Some(value) = world::stored_property(ctx, id, key) {
                    properties.insert(key.into(), value);
                }
            }
            let object = asset(ctx, id);
            if let Some(parent) = object.as_ref().and_then(read) {
                depth = depth.max(parent.depth + 1);
            }
            bytes += 512
                + name.len()
                + 4 * serde_json::to_vec(&(&properties, &attributes, &tags))
                    .ok()?
                    .len();
            if bytes > 4 * 1024 * 1024 || depth > 32 {
                return None;
            }
            sources.push(Source {
                class,
                name,
                properties,
                attributes,
                tags,
                pose: input.cf.clone(),
                size: input.size,
                _asset: object,
            });
        }
        Some(Rc::new(Self {
            sources,
            depth,
            registry: Rc::downgrade(&ctx.borrow().assets.registry),
            charged: Cell::new(false),
            bytes,
        }))
    }
}

pub(super) fn attach(ctx: &WorldRef, result: &Value, history: &Rc<History>) {
    let Some(object) = world::instance_id(result).and_then(|id| asset(ctx, &id)) else {
        return;
    };
    let _ = Mesh(object).write(|g, _| {
        if history.reserve() {
            g.history = Some(history.clone());
        }
        Ok(())
    });
}

#[cfg(test)]
#[test]
fn failed_split_releases_partial_results_and_history_before_retry() -> Result<()> {
    let (lua, ctx) = crate::rust_host::editable_tests::setup()?;
    let registry = ctx.borrow().assets.registry.clone();
    lua.load(r#"
        local a=Instance.new("Part")
        a.Size=p(2,2,2)
        local b=a:Clone()
        b.Position=p(8,0,0)
        local service=game:GetService("GeometryService")
        function splitPair() return service:UnionAsync(a,{b}) end
        local pieces=splitPair()
        pieces[2]:Destroy()
        first=pieces[1]
    "#).exec()?;
    let one_piece = registry.used.get();
    lua.load("first:Destroy()").exec()?;
    assert_eq!(registry.used.get(), 0);
    // Leave room for one complete result and only the next mesh header.
    let held = LIMIT - one_piece - HEADROOM;
    let reservation = Object::new(&ctx, "EditableMesh", held, || Payload::Mesh(Box::default())).unwrap();
    for _ in 0..3 {
        let serial = registry.next.get();
        lua.load(r#"
            local ok,msg=pcall(splitPair)
            assert(not ok and string.find(tostring(msg),"memory budget"),tostring(msg))
        "#).exec()?;
        assert_eq!(registry.next.get(), serial + 2);
        assert_eq!(registry.used.get(), held);
        assert_eq!(registry.by_id.borrow().len(), 1);
        assert!(ctx.borrow().nodes.live_class_ids("UnionOperation").is_empty());
    }
    drop(reservation);
    lua.load("local pieces=splitPair(); assert(#pieces==2); for _,p in pieces do p:Destroy() end").exec()?;
    assert_eq!(registry.used.get(), 0);
    Ok(())
}

#[cfg(test)]
#[test]
fn split_history_is_charged_once_and_released_with_last_piece() -> Result<()> {
    let (lua, ctx) = crate::rust_host::editable_tests::setup()?;
    let registry = ctx.borrow().assets.registry.clone();
    let baseline = registry.used.get();
    lua.load(r#"
        local a=Instance.new("Part")
        a.Size=p(2,2,2)
        a:SetAttribute("Label",string.rep("x",2048))
        local b=a:Clone()
        b.Position=p(8,0,0)
        pieces=game:GetService("GeometryService"):UnionAsync(a,{b})
        assert(#pieces==2)
    "#).exec()?;
    let total = registry.used.get() - baseline;
    let pieces = lua.globals().get::<Table>("pieces")?;
    let history_bytes = {
        let get = |i| {
            let part = pieces.raw_get::<Value>(i).unwrap();
            let id = world::instance_id(&part).unwrap();
            read(&asset(&ctx, &id).unwrap()).unwrap()
        };
        let history = get(1);
        assert!(Rc::ptr_eq(&history, &get(2)));
        history.bytes
    };
    lua.load("pieces[1]:Destroy()").exec()?;
    let remaining = registry.used.get() - baseline;
    assert_eq!(total - remaining, remaining - history_bytes);
    lua.load(r#"
        local original=game:GetService("GeometryService"):SeparateAsync({pieces[2]})
        assert(#original==2 and #original[1]:GetAttribute("Label")==2048)
        pieces[2]:Destroy()
    "#).exec()?;
    assert_eq!(registry.used.get(), baseline);
    Ok(())
}

pub(super) fn separate(lua: &Lua, ctx: &WorldRef, args: MultiValue) -> Result<Table> {
    let parts = table(args.front())?;
    if !(1..=128).contains(&parts.raw_len()) {
        return Err(err("Expected 1..128 parts"));
    }
    let mut pending = Vec::new();
    let mut count = 0;
    let mut bytes = 0;
    for i in 1..=parts.raw_len() {
        let id = world::instance_id_in(&parts.raw_get::<Value>(i)?, ctx)
            .filter(|id| world::is_a(ctx, id, "PartOperation"))
            .ok_or_else(|| err("PartOperation expected"))?;
        let input = Input::new(ctx, &id)?;
        let history = asset(ctx, &id)
            .as_ref()
            .and_then(read)
            .ok_or_else(|| err("Solid operation history is unavailable"))?;
        count += history.sources.len();
        // Repeated references share history, but each restored instance
        // receives its own property map, including any collision triangles.
        bytes += history.bytes;
        if count > 256 || bytes > 16 * 1024 * 1024 {
            return Err(err("Too many separated parts"));
        }
        let size = prop(ctx, &id, "MeshSize")?;
        let mut center = vec3(&world::get_property(ctx, &id, "__EditableMeshCenter")?)?;
        if let Some(offset) = world::stored_property(ctx, &id, "__SolidOrigin").filter(|v| !v.is_null()) {
            center = add(center, vec3(&offset)?);
        }
        let scale: V = std::array::from_fn(|i| input.size[i] / size[i].max(0.001));
        let inverse = movement::inverse(&history.sources[0].pose);
        pending.push((input, history, center, scale, inverse));
    }
    let list = lua.create_table_with_capacity(count, 0)?;
    for (input, history, center, scale, inverse) in pending {
        for source in &history.sources {
            let mut local = movement::compose(&inverse, &source.pose);
            local.position = std::array::from_fn(|i| (local.position[i] - center[i]) * scale[i]);
            let pose = movement::compose(&input.cf, &local);
            let mut props = source.properties.clone();
            let size: V = std::array::from_fn(|i| {
                let axis: V = std::array::from_fn(|j| local.rotation[3 * j + i] * scale[j]);
                source.size[i] * length(axis)
            });
            props.insert("Size".into(), json!({"$vector3":size}));
            for (key, value) in movement::part_fields(&pose) {
                props.insert(key.into(), value);
            }
            match world::create_with_tags(
                lua,
                ctx,
                &source.class,
                None,
                Some((&source.name, props)),
                Some(&source.attributes),
                &source.tags,
            ) {
                Ok(part) => list.raw_push(part)?,
                Err(e) => {
                    for item in list.sequence_values::<Value>().flatten() {
                        if let Some(id) = world::instance_id(&item) {
                            let _ = world::destroy_instance(lua, ctx, &id);
                        }
                    }
                    return Err(e);
                }
            }
        }
    }
    Ok(list)
}
