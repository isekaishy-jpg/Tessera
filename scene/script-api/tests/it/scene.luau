--!native
local savedGet, savedRow, savedField, savedAccess
local function fields(api)
    local health = api.component("Health", {{"alive","bool"}, {"max","u64"}, {"hp","u32"}, {"hp.bonus[1]","u32"}}, "dense")
    local shield = api.component("Shield", {{"axis","vec3"},{"rotation","quat"}}, "sparse")
    local hp = api.field("Health","hp")
    local bonus = api.field("Health",'["hp.bonus[1]"]')
    return function(rows)
        for _,row in rows do
            api.add(row,health,{alive=true, max=9007199254740991, hp=30, ["hp.bonus[1]"]=5})
            api.set(row,bonus,api.get(row,bonus)+2)
            api.add(row,shield,{axis=vector.create(1,-2,3),rotation={0,0,0,1}})
            assert(api.get(row,api.field("Health","max")) == 9007199254740991)
            assert(api.get(row,api.field("Shield","rotation"))[4] == 1)
            api.set(row,hp,api.get(row,hp)+12)
        end
        savedGet, savedRow, savedField = api.get, rows[1], hp
        savedAccess = api.access(hp)
    end
end
return {
    fields=fields,
    stale=function(api)
        return function(rows)
            assert(not pcall(savedGet,savedRow,savedField))
            assert(not pcall(savedAccess,savedRow))
            assert(not pcall(api.get,savedRow,api.field("Health","hp")))
            assert(not pcall(api.get,rows[1],savedField))
        end
    end,
    reincarnation=function(api)
        return function()
            assert(not pcall(api.get,savedRow,savedField))
            assert(not pcall(api.set,savedRow,savedField,7))
        end
    end,
    rejected=function(api)
        return function(rows)
            local row, hp = rows[1], api.field("Health","hp")
            local shield = api.component("Shield", {{"axis","vec3"},{"rotation","quat"}}, "sparse")
            assert(not pcall(api.add,row,shield,{axis=42}))
            local named = api.component("Numbered", {{"1", "u32"}}, "dense")
            api.add(row, named, {["1"] = 17})
            assert(not pcall(api.add, row, named, {["1"] = 18, [1] = 19}))
            assert(api.get(row, api.field("Numbered", '["1"]')) == 17)
            assert(not pcall(api.component,"Shield",{{"hp","f32"}},"sparse"))
            assert(not pcall(api.set,row,hp,-1))
            local max = api.field("Health","max")
            assert(not pcall(api.set,row,max,"5"))
            assert(not pcall(api.set,row,max,9007199254740992))
            local health = api.component("Health", {{"alive","bool"}, {"max","u64"}, {"hp","u32"}, {"hp.bonus[1]","u32"}}, "dense")
            assert(not pcall(api.add,row,health,{max="18446744073709551615"}))
            assert(not pcall(api.get,row+0.5,hp))
            assert(not pcall(api.get,row,0/0))
            local getHp, setHp = api.access(hp)
            assert(getHp == api.access(hp))
            setHp(row,getHp(row))
            assert(not pcall(api.set,row,hp,2.5))
            assert(not pcall(function() rows[1]=0 end))
            assert(io == nil and os.execute == nil and loadfile == nil)
        end
    end,
    members=function(api)
        local tag = api.component("Tag", {{"label","string"},{"owner","entity"},{"mode",{"Idle","Run"}}}, "sparse")
        local label, owner, mode = api.field("Tag","label"), api.field("Tag","owner"), api.field("Tag","mode")
        return function(rows)
            local a, b = rows[1], rows[2]
            api.add(a, tag, {label="scout", owner=b})
            api.add(b, tag)
            assert(api.get(a, label) == "scout" and api.get(a, owner) == b)
            assert(api.get(a, mode) == "Idle" and api.get(b, owner) == nil and api.get(b, label) == "")
            api.set(a, label, "ranger")
            api.set(a, mode, "Run")
            api.set(a, owner, nil)
            api.set(b, owner, a)
            assert(not pcall(api.set, a, mode, "Fly"))
            assert(not pcall(api.add, a, tag, {mode="Fly"}))
            assert(not pcall(api.component, "Bad", {{"m",{"A","A"}}}, "dense"))
            assert(not pcall(api.component, "Bad", {{"m","text"}}, "dense"))
        end
    end,
    memory=function()
        return function() buffer.create(8000000) end
    end,
    empty=function() return function() end end,
}
