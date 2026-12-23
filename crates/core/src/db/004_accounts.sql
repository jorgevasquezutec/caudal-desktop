-- Cuentas, billeteras y tarjetas de la persona.
create table accounts (
  id text primary key,
  name text not null check (length(trim(name)) between 1 and 60),
  kind text not null check (kind in ('bank', 'cash', 'card')),
  -- Nulo = lleva soles y dólares por separado, como casi toda tarjeta.
  currency text check (currency in ('PEN', 'USD')),
  -- El banco con el que llegan sus movimientos.
  provider text,
  number text,
  -- Solo tarjetas: día en que cierra el ciclo y día en que se paga.
  closing_day integer check (closing_day between 1 and 31),
  due_day integer check (due_day between 1 and 31),
  created_at text not null,
  updated_at text not null
) strict;
create unique index accounts_name_idx on accounts (name collate nocase);

-- Saldos comprobados: los que imprime el banco o los que escribe la persona. Lo
-- que se debe en una tarjeta es negativo. El de hoy se calcula desde el último.
create table account_balances (
  account_id text not null references accounts(id) on delete cascade,
  currency text not null check (currency in ('PEN', 'USD')),
  at text not null,
  balance integer not null,
  source text not null check (source in ('manual', 'statement')),
  primary key (account_id, currency, at)
) strict, without rowid;

alter table movements add column account_id text references accounts(id) on delete set null;
-- La cuenta propia a la que llegó: un pase, o el pago de una tarjeta.
alter table movements add column to_account_id text references accounts(id) on delete set null;
-- Día con el que figura en el estado de cuenta, que puede ser posterior.
alter table movements add column posted_on text;
-- En cuántas cuotas se compró con la tarjeta. Nulo = una.
alter table movements add column installments integer check (installments between 2 and 60);
create index movements_account_idx on movements (account_id, occurred_at) where account_id is not null;
create index movements_to_account_idx on movements (to_account_id, occurred_at) where to_account_id is not null;
