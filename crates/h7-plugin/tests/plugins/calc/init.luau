h7.export("add", function(args, ctx)
    return { sum = args.a + args.b, caller = ctx.caller, depth = ctx.depth }
end)
h7.export("div", function(args)
    if args.b == 0 then
        error("division by zero")
    end
    return args.a / args.b
end)
h7.export("spin", function()
    while true do
    end
end)
-- Ping-pong with calc-user until the depth limit stops it.
h7.export("ping", function(args, ctx)
    return h7.plugins.call("calc-user", "pong", { n = args.n + 1 })
end)
