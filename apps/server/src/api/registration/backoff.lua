-- Address and network failure windows, two waits, and a network heat index.
-- All copies use the same clock. Each failure has a fresh opaque member id.
local op, event = ARGV[1], ARGV[2]
local address, network = tonumber(ARGV[3]), tonumber(ARGV[4])
if op == 'check' then
  local wait = math.max(0, redis.call('PTTL', KEYS[3]), redis.call('PTTL', KEYS[4]))
  return math.ceil(wait / 1000)
end
local now = tonumber(redis.call('TIME')[1])
local cutoff = now - 3600
redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', cutoff)
if op == 'refund' then
  redis.call('ZREMRANGEBYRANK', KEYS[1], 0, 1)
  if redis.call('ZCARD', KEYS[1]) <= address then redis.call('DEL', KEYS[3]) end
  return 0
end
redis.call('ZREMRANGEBYSCORE', KEYS[2], '-inf', cutoff)
redis.call('ZREMRANGEBYSCORE', KEYS[5], '-inf', cutoff)
if redis.call('ZCARD', KEYS[5]) >= 50 then
  network = math.max(address, math.floor(network / 2))
end
local function fail(key, pause, limit)
  redis.call('ZADD', key, now, event)
  redis.call('EXPIRE', key, 3600)
  local over = redis.call('ZCARD', key) - limit
  if over > 0 then
    local wait = math.min(3600, 2 ^ math.min(12, over))
    redis.call('SET', pause, 1, 'EX', wait)
  end
end
fail(KEYS[1], KEYS[3], address)
fail(KEYS[2], KEYS[4], network)
-- The fifth newest failure controls when this network leaves the hot set.
local fifth = redis.call('ZREVRANGE', KEYS[2], 4, 4, 'WITHSCORES')
if #fifth == 2 then
  redis.call('ZADD', KEYS[5], fifth[2], KEYS[2])
  redis.call('EXPIRE', KEYS[5], 3600)
end
return 0
