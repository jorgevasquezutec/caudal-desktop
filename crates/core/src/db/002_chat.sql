-- Cambios que se piden desde el chat. El agente solo los deja aquí: los aplica
-- la app cuando la persona confirma.
create table chat_changes (
  id text primary key,
  -- Respuesta del asistente a la que pertenecen: se confirman y deshacen juntos.
  turn text not null,
  change text not null,
  -- Lo que se le muestra a la persona, calculado al ensayar el cambio.
  effect text not null,
  status text not null default 'pending' check (status in ('pending', 'done', 'canceled', 'undone')),
  -- Filas antes y después, para deshacerlo.
  undo text,
  created_at text not null,
  decided_at text
) strict;
create index chat_changes_turn_idx on chat_changes (turn, status);

-- Meses de un recurrente que la persona borró: no se vuelven a crear.
create table recurring_skips (
  recurring_id text not null references recurring(id) on delete cascade,
  period text not null,
  primary key (recurring_id, period)
) strict, without rowid;
