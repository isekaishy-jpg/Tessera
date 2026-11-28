--!native
return {
    calibrate = function(api)
        local component = api.component("Calibration", {{"offset", "i32"}}, "sparse")
        local offset = api.field("Calibration", "offset")
        local distance, move = api.access(api.field("Motion", "distance"))
        return function(owners)
            local adjustments = {8, 3}
            for index, row in owners do
                api.add(row, component, {offset = adjustments[index]})
                move(row, distance(row) + api.get(row, offset))
            end
        end
    end
}
