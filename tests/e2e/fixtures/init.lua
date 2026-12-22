local lb = ladybird

lb.action("e2e.hello", "test", function(ctx)
  lb.notify { title = "lua", body = "hi" }
  return "ok"
end)
