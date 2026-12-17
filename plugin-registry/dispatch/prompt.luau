-- The texts /dispatch writes: the model's question, the issue, and the
-- local agent's instructions.

local prompt = {}

-- Asks a small model for a title and a summary of a report.
function prompt.summary(message: string, details: string): string
  return "You file GitHub issues for H7, a terminal app that drives the Claude Code CLI"
    .. " (a Rust server, a TypeScript TUI, Luau plugins). A user reported a problem;"
    .. " debug details follow. Reply with exactly two lines and nothing else:\n"
    .. "TITLE: <a specific issue title, at most 70 characters>\n"
    .. "SUMMARY: <2 to 4 sentences: what goes wrong, when, and what the details suggest>\n\n"
    .. "Report:\n"
    .. message
    .. "\n\nDebug details:\n"
    .. details
end

-- The model's answer as a title and a summary; nil parts it did not give.
function prompt.parse(answer: string?): (string?, string?)
  if not answer then
    return nil, nil
  end
  local title = string.match(answer, "TITLE:%s*([^\n]+)")
  local summary = string.match(answer, "SUMMARY:%s*(.+)$")
  if title then
    title = string.gsub(title, "^%s+", "")
    title = string.gsub(title, "%s+$", "")
    title = string.gsub(title, "^[\"']+", "")
    title = string.gsub(title, "[\"']+$", "")
  end
  if summary then
    summary = string.gsub(summary, "%s+$", "")
  end
  return title, summary
end

-- The marker the dispatch workflow and readers know an issue by.
prompt.MARKER = "<!-- h7-dispatch v1 -->"

function prompt.body(message: string, summary: string, details: string): string
  return prompt.MARKER
    .. "\n\n## Report\n\n"
    .. message
    .. "\n\n## Summary\n\n"
    .. summary
    .. "\n\n_Written by a model from the report and the details below._"
    .. "\n\n## Debug details\n\n"
    .. details
    .. "\n\n---\n"
    .. "Filed with `/dispatch` from H7. Home paths, user names, emails, tokens and ids"
    .. " were scrubbed, and the reporter saw this text before it was posted. A local agent"
    .. " of the reporter's works on a fix and opens a pull request that references this issue."
end

-- `dispatch/<n>-<slug>`: the slug from the title, a few words.
function prompt.slug(title: string): string
  local slug = string.lower(title)
  slug = string.gsub(slug, "[^%w]+", "-")
  slug = string.gsub(slug, "^%-+", "")
  slug = string.gsub(slug, "%-+$", "")
  if #slug > 40 then
    slug = string.sub(slug, 1, 40)
    slug = string.gsub(slug, "%-[^%-]*$", "")
  end
  if slug == "" then
    slug = "fix"
  end
  return slug
end

-- What the local agent does, from the issue to a reviewed pull request.
function prompt.agent(spec: { repo: string, number: number, branch: string, base: string, rounds: number }): string
  local n = tostring(spec.number)
  return table.concat({
    "You are fixing issue #" .. n .. " of " .. spec.repo .. ", filed with /dispatch from H7.",
    "You are in a fresh git worktree of " .. spec.repo .. " on branch `" .. spec.branch
      .. "`, made from `origin/" .. spec.base .. "`.",
    "",
    "Keep a todo list (TodoWrite) of these steps so the progress shows:",
    "1. Read the issue: `gh issue view " .. n .. " --repo " .. spec.repo .. " --comments`.",
    "2. Read README.md, CONTRIBUTING.md and the code involved until you understand the cause.",
    "3. Fix it on this branch, with a test that fails without the fix. Follow CONTRIBUTING.md"
      .. " (small change, its style, its checks; keep builds light as it says).",
    "4. Review your own diff (`git diff origin/" .. spec.base .. "...`) as a strict reviewer:"
      .. " correctness, tests, style, scope. Fix what you find. Do at most "
      .. tostring(spec.rounds) .. " review rounds, then stop reviewing.",
    "5. Commit with a clear message. No Co-Authored-By lines and no mention of AI.",
    "6. Push: `git push -u origin " .. spec.branch .. "`. If you may not push to " .. spec.repo
      .. ", fork it (`gh repo fork " .. spec.repo .. " --remote --remote-name fork`) and"
      .. " `git push -u fork " .. spec.branch .. "`.",
    "7. Open a pull request into `" .. spec.base .. "`: `gh pr create --repo " .. spec.repo
      .. " --base " .. spec.base .. " --head <your-login>:" .. spec.branch
      .. " --label dispatch` (if adding the label fails, open it without `--label`; a"
      .. " workflow adds it). The title says what the fix does. The body starts with `Fixes #"
      .. n .. "`, says what changed and how it was tested, and ends with the line"
      .. " `Opened by /dispatch from #" .. n .. ".`",
    "8. Reply with the pull request's URL.",
    "",
    "Never force-push, never push to " .. spec.base .. ", and never touch other branches.",
    "If the issue is not a bug in this repository or cannot be fixed safely, say why on the"
      .. " issue (`gh issue comment " .. n .. " --repo " .. spec.repo .. "`) and stop.",
  }, "\n")
end

return prompt
