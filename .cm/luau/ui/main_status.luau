--!strict
local M = {}

type RepositoryFacts = {
    repository: { name: string, base_branch: string, deploy_command: boolean },
    undeployed: { { ticket: string, title: string } },
}
type ProjectFacts = { repositories: { RepositoryFacts } }
type PlanElement = { kind: "title", text: string } | { kind: "text", markdown: string }

local UNDEPLOYED_LIMIT = 30

local function inlineText(value: string): string
    local singleLine = string.gsub(value, "[\r\n]+", " ")
    local escaped = string.gsub(singleLine, "%p", "\\%0")
    return escaped
end

local function appendRepository(plan: { PlanElement }, facts: RepositoryFacts)
    local repo = facts.repository
    table.insert(plan, { kind = "title", text = `{repo.name} · {repo.base_branch}` })

    for _, ticket in ipairs(facts.undeployed) do
        table.insert(plan, {
            kind = "text",
            markdown = `**{inlineText(ticket.ticket)}** {inlineText(ticket.title)}`,
        })
    end

    local count = #facts.undeployed
    if count == 0 then
        table.insert(plan, { kind = "text", markdown = "Список задач без успешной выкладки пуст." })
    elseif count == UNDEPLOYED_LIMIT then
        table.insert(plan, {
            kind = "text",
            markdown = `Показаны {UNDEPLOYED_LIMIT} самых ранних задач. Это лимит списка.`,
        })
    end

    if not repo.deploy_command then
        table.insert(plan, { kind = "text", markdown = "Команда выкладки в CM не подтверждена." })
    end
end

function M.view(facts: ProjectFacts): { PlanElement }
    local plan: { PlanElement } = {
        { kind = "title", text = "Уже в основных ветках · без успешной выкладки в CM" },
    }
    for _, repo in ipairs(facts.repositories) do
        appendRepository(plan, repo)
    end

    table.insert(plan, {
        kind = "text",
        markdown = "CM показывает задачи до первой успешной выкладки, в которую они вошли. Если задачи нет в списке, её статус неизвестен.",
    })
    return plan
end

return M
