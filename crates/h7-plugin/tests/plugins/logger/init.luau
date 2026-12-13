-- Test fixture (never shipped): logs when it loads and when /say runs.
h7.log.info("loaded")
h7.command("say", function(args)
    h7.log.warn("said " .. args)
end)
