--!native
local function step(api)
    local p = api.field("Transform", "translation")
    local v = api.field("Velocity", "linear")
    local position, setPosition = api.access(p)
    local velocity = api.access(v)
    return function(row)
        setPosition(row, position(row) + velocity(row) * 0.016)
    end
end

local function list(api)
    local update = step(api)
    return function(rows)
        for _, row in rows do update(row) end
    end
end

local function columns(views, count)
    local p, v = views[1], views[2]
    local positions, speeds = p.data, v.data
    local ps, vs = p.stride, v.stride
    local pi, vi = p.offset, v.offset
    local read, write = buffer.readf32, buffer.writef32
    for _ = 1, count do
        write(positions, pi, read(positions, pi) + read(speeds, vi) * 0.016)
        write(positions, pi+4, read(positions, pi+4) + read(speeds, vi+4) * 0.016)
        write(positions, pi+8, read(positions, pi+8) + read(speeds, vi+8) * 0.016)
        pi += ps
        vi += vs
    end
end

return {each = step, list = list, columns = columns}

