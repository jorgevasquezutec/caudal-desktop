-- Un movimiento repartido entre categorías. Lo que no está en ninguna parte es de la
-- categoría del movimiento, así que siempre suma lo que se pagó.
create table movement_parts (
  movement_id text not null references movements(id) on delete cascade,
  position integer not null,
  category_id text references categories(id) on delete set null,
  amount integer not null check (amount > 0),
  primary key (movement_id, position)
) strict, without rowid;
create index movement_parts_category_idx on movement_parts (category_id);

-- La compra que devuelve este ingreso. No suma como ingreso: la compra costó menos.
alter table movements add column refund_of text references movements(id) on delete set null;
create index movements_refund_idx on movements (refund_of) where refund_of is not null;

-- Cuánto se quiere gastar al mes, desde un mes en adelante. Vale la fila más reciente
-- que ya empezó, para que cambiar el de hoy no cambie los meses que pasaron.
create table budgets (
  id text primary key,
  -- Nulo = todo el gasto del mes.
  category_id text references categories(id) on delete cascade,
  currency text not null check (currency in ('PEN', 'USD')),
  start_period text not null,
  -- Cero = desde aquí ya no hay presupuesto.
  amount integer not null check (amount >= 0),
  -- Lo que sobra o falta pasa al mes siguiente.
  carry integer not null default 0 check (carry in (0, 1)),
  created_at text not null
) strict;
create unique index budgets_start_idx on budgets (coalesce(category_id, ''), currency, start_period);
