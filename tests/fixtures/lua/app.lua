-- Lua summarizer fixture

local json = require("json")

local function parse_input(text)
    return json.decode(text)
end

function main()
    local data = parse_input('{"key": "value"}')
    print(data.key)
end

local MAX_RETRIES = 3

--[[ long comment
function fake() end
]]

local function helper(x)
    return x * 2
end
