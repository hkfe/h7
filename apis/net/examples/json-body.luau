--!strict
-- A request body is a string (sent as is) or a JSON object or array.
local Net = h7:GetService("Net")

local _object = Net:Post("https://api.github.com/x", { title = "hi", draft = false })
local _array = Net:Post("https://api.github.com/x", { 1, 2 })
local _empty = Net:Post("https://api.github.com/x", h7:Array())

local labels = h7:Array()
labels[#labels + 1] = "bug"
table.insert(labels, "ui")
local _built = Net:Request({ Url = "https://api.github.com/x", Method = "PUT", Body = labels })
local _literal = Net:Request({ Url = "https://api.github.com/x", Method = "POST", Body = { 1, 2 } })
local _text = Net:Post("https://api.github.com/x", "plain text")
