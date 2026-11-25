-- One bounded batch, namespaced to this fixture. Every write is repeatable.
local action = ARGV[1]
local size = ARGV[2]
local first = tonumber(ARGV[3])
local last = tonumber(ARGV[4])
local expected = tonumber(ARGV[5])
local marker = "ds:fixture:size"
local current = redis.call("GET", marker)
if current and current ~= size then return redis.error_reply("different existing dataset size") end
if action == "seed" then redis.call("SETNX", marker, size)
elseif current ~= size then return redis.error_reply("missing fixture size marker") end
local types = {"string", "hash", "list", "set", "zset", "stream"}
for i = first, last do
    local key = string.format("ds:fixture:data:%06d", i)
    local kind = types[1 + (i - 1) % #types]
    if action == "seed" and redis.call("EXISTS", key) == 0 then
        if kind == "string" then redis.call("SET", key, "order:" .. i)
        elseif kind == "hash" then redis.call("HSET", key, "id", i, "status", "paid")
        elseif kind == "list" then redis.call("RPUSH", key, "placed", "paid")
        elseif kind == "set" then redis.call("SADD", key, "customer", "returning")
        elseif kind == "zset" then redis.call("ZADD", key, i, "score")
        else redis.call("XADD", key, "1-0", "event", "placed") end
        if i == 1 then redis.call("EXPIRE", key, 315360000) end
    end
    if redis.call("TYPE", key).ok ~= kind then return redis.error_reply("native type mismatch at " .. i) end
end
if last == expected then
    local cursor, count = "0", 0
    repeat
        local response = redis.call("SCAN", cursor, "MATCH", "ds:fixture:data:*", "COUNT", 500)
        cursor = response[1]
        count = count + #response[2]
    until cursor == "0"
    if count ~= expected then return redis.error_reply("unexpected key count") end
    if redis.call("GET", "ds:fixture:data:000001") ~= "order:1"
        or redis.call("TTL", "ds:fixture:data:000001") <= 0
        or redis.call("HGET", "ds:fixture:data:000002", "status") ~= "paid"
        or redis.call("LLEN", "ds:fixture:data:000003") ~= 2
        or redis.call("SISMEMBER", "ds:fixture:data:000004", "returning") ~= 1
        or tonumber(redis.call("ZSCORE", "ds:fixture:data:000005", "score")) ~= 5
        or redis.call("XLEN", "ds:fixture:data:000006") ~= 1 then
        return redis.error_reply("fixture values or TTL mismatch")
    end
end
return last - first + 1
