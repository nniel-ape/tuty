--!strict
local panel = require("ui/main_status")
local tests = {}

function tests.test_project_lists_each_repository_in_fact_order()
    local plan = panel.view({
        repositories = {
            {
                repository = { name = "tuty", base_branch = "main", deploy_command = true },
                undeployed = {
                    { ticket = "r2#01", title = "First ticket" },
                    { ticket = "r1#02", title = "Second ticket" },
                },
            },
            {
                repository = { name = "docs", base_branch = "trunk", deploy_command = false },
                undeployed = { { ticket = "r1#03", title = "Docs ticket" } },
            },
        },
    })

    assert(#plan == 8)
    assert(plan[1].kind == "title" and string.find(plan[1].text, "без успешной выкладки в CM", 1, true))
    assert(plan[2].text == "tuty · main")
    assert(plan[3].markdown == "**r2\\#01** First ticket")
    assert(plan[4].markdown == "**r1\\#02** Second ticket")
    assert(plan[5].text == "docs · trunk")
    assert(plan[6].markdown == "**r1\\#03** Docs ticket")
    assert(plan[7].markdown == "Команда выкладки в CM не подтверждена.")
    assert(string.find(plan[8].markdown, "её статус неизвестен", 1, true))
    for _, element in ipairs(plan) do
        assert(element.kind == "title" or element.kind == "text")
    end
end

function tests.test_empty_list_with_unconfirmed_deploy()
    local plan = panel.view({
        repositories = {
            {
                repository = { name = "tuty", base_branch = "main", deploy_command = false },
                undeployed = {},
            },
        },
    })

    assert(#plan == 5)
    assert(plan[3].markdown == "Список задач без успешной выкладки пуст.")
    assert(plan[4].markdown == "Команда выкладки в CM не подтверждена.")
    assert(string.find(plan[5].markdown, "её статус неизвестен", 1, true))
end

function tests.test_limit_applies_per_repository()
    local capped = {}
    local belowLimit = {}
    for i = 1, 30 do
        local ticket = { ticket = `r1#{i}`, title = `Ticket {i}` }
        table.insert(capped, ticket)
        if i < 30 then
            table.insert(belowLimit, ticket)
        end
    end

    local plan = panel.view({
        repositories = {
            {
                repository = { name = "tuty", base_branch = "main", deploy_command = true },
                undeployed = capped,
            },
            {
                repository = { name = "docs", base_branch = "main", deploy_command = true },
                undeployed = belowLimit,
            },
        },
    })

    assert(#plan == 64)
    assert(plan[32].markdown == "**r1\\#30** Ticket 30")
    assert(plan[33].markdown == "Показаны 30 самых ранних задач. Это лимит списка.")
    assert(plan[34].text == "docs · main")
    assert(plan[63].markdown == "**r1\\#29** Ticket 29")
    assert(string.find(plan[64].markdown, "её статус неизвестен", 1, true))
end

function tests.test_ticket_title_is_plain_text()
    local plan = panel.view({
        repositories = {
            {
                repository = { name = "tuty", base_branch = "main", deploy_command = true },
                undeployed = { { ticket = "r1#01", title = "[Text](url)\n`code`" } },
            },
        },
    })

    assert(plan[3].markdown == "**r1\\#01** \\[Text\\]\\(url\\) \\`code\\`")
end

return tests
