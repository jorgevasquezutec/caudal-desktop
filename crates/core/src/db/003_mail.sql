-- De qué remitentes ya se leyó todo el historial de cada buzón. A los que se
-- agreguen después les falta esa lectura. Nulo = no se sabe: los que hay hoy
-- cuentan como leídos, para no traer otra vez años de correo.
alter table mailboxes add column senders text;

-- Pagos parecidos que la persona dijo que son distintos: no se le pregunta de nuevo.
create table distinct_movements (
  from_bank text not null references movements(id) on delete cascade,
  noted text not null references movements(id) on delete cascade,
  primary key (from_bank, noted)
) strict, without rowid;
create index distinct_movements_noted_idx on distinct_movements (noted);
create index movements_amount_idx on movements (amount, occurred_at);
