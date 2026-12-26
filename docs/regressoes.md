---
tipo: regressoes
projeto: h3mail
atualizado: 2026-12-25
---

# Regressões e bugs conhecidos

Contexto de regressão do projeto. Lido pelo agente **antes** de mexer no código e atualizado **a cada bug corrigido**.
Fonte versionada no próprio repositório; não guarde segredos, senhas, tokens nem dados pessoais aqui.

## Como rodar os testes de regressão

```bash
cargo xtask ci                                   # tudo, antes de cada commit
cargo test -p mailcraft-ui-egui --lib assistant  # o painel do assistente
cargo test -p mailcraft assistant                # Claude Code e Gemini no app
cargo test -p mailcraft-net gemini               # o cliente do Gemini
```

## Padrões de bug recorrentes

Regras curtas. Confira antes de alterar a área citada.

- **Comando novo em `engine/src/cmd/`:** `cmd` não pode depender de `engine::agents` (vira ciclo entre módulos; `cargo xtask modules --cycles` recusa). O que os dois usam vai em `session/prefs.rs`.
- **Preferência nova em `Prefs`:** entra também em `ORG_SETTINGS` (`session/organisation.rs`), com o tamanho do vetor ajustado.
- **Comando que só o usuário roda** (`agents_never`): a lista em `tests/agents/free.rs` muda junto.
- **Texto novo na interface:** precisa de tradução nos 21 catálogos (`ui-egui/src/i18n/*.tsv`), senão `every_interface_string_is_translated` falha.
- **`claude` iniciado pelo app:** sempre com `--tools ""`, `--setting-sources ""` e `--strict-mcp-config`, e sem as variáveis `CLAUDE*` herdadas. Sem isso, os hooks e a memória do usuário recebem o conteúdo dos emails, ou a conta usada é outra.

## Registro de bugs

- (nenhum ainda)
