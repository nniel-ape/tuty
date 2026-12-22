Что уже в main

Write the panel `.cm/luau/ui/main_status.luau` of the Repository tuty (a Project panel: it gets the facts of every Repository of the Project).

Goal: Show Tickets merged into main that have no successful deploy recorded in CM. Show each Ticket ID and title, the 30-item limit when reached, and whether the deploy command is missing. Explain that an absent Ticket has unknown status.

Why the Foreman proposes it: On 21 Dec the person asked «Так, а вот то, что оно переместилось в готово. Что дальше?» and «Подожди, а готово? Это значит, что оно уже в мейне, правильно или как?»

How:
1. Read `cm luau guide` first: the facts a panel gets, its plan elements, the actions and the sandbox.
2. Put the logic in functions of the module and test them in `.cm/luau/ui/main_status_test.luau` (`test_*` functions on hand-made facts).
3. Before you finish, run `cm luau check 3 ui/main_status.luau` in your working folder: the Merge train's check and the panel's `view` on the live facts. Fix every problem it names.
4. Change nothing outside `.cm/luau/`.

Criteria: `cm luau check 3 ui/main_status.luau` says `ok`; the panel shows the goal on the live facts; every button has its `on_<id>` handler.

A draft from the Foreman, checked on the live facts; start from it and change what the goal needs:

```luau
--!strict
local M = {}

function M.view(f: any): { any }
    local plan: { any } = {
        { kind = "title", text = `Уже в {f.repository.base_branch} · без успешной выкладки в CM` },
    }
    for _, t in ipairs(f.undeployed) do
        table.insert(plan, { kind = "text", markdown = `**{t.ticket}** {t.title}` })
    end
    if #f.undeployed == 0 then
        table.insert(plan, { kind = "text", markdown = "Нет задач, ожидающих выкладки." })
    elseif #f.undeployed == 30 then
        table.insert(plan, { kind = "text", markdown = "Показаны 30 самых ранних задач." })
    end
    if not f.repository.deploy_command then
        table.insert(plan, { kind = "text", markdown = "Команда выкладки в CM не подтверждена." })
    end
    table.insert(plan, { kind = "text", markdown = "CM показывает здесь задачи до первой успешной выкладки. По отсутствию задачи в списке нельзя судить о её статусе." })
    return plan
end

return M
```