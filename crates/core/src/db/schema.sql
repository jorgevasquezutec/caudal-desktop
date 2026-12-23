-- Caudal: esquema inicial (SQLite, un usuario por instalación).
--
-- Convenciones:
--   montos      INTEGER en céntimos
--   tipo cambio INTEGER en diezmilésimas de sol
--   porcentajes INTEGER en centésimas de punto (1000 = 10 %)
--   instantes   TEXT ISO UTC de ancho fijo ("2026-07-14T04:41:00.000Z")
--   fechas      TEXT "AAAA-MM-DD"; períodos TEXT "AAAA-MM" (calendario de Lima)
--   listas      TEXT con JSON

create table settings (
  key text primary key,
  value text not null
) strict;

create table categories (
  id text primary key,
  name text not null check (length(trim(name)) between 1 and 60),
  kind text not null check (kind in ('income', 'expense')),
  is_default integer not null default 0,
  -- Concepto de la deducción de 3 UIT al que corresponde, según el usuario.
  deduction_concept text check (deduction_concept in (
    'restaurantes_hoteles', 'servicios_medicos', 'servicios_profesionales', 'alquiler', 'essalud_hogar')),
  created_at text not null
) strict;
create unique index categories_name_idx on categories (kind, name collate nocase);

create table tags (
  id text primary key,
  name text not null check (length(trim(name)) between 1 and 40),
  created_at text not null
) strict;
create unique index tags_name_idx on tags (name collate nocase);

create table rules (
  id text primary key,
  keyword text not null check (length(trim(keyword)) >= 2),
  category_id text references categories(id) on delete cascade,
  tag_ids text not null default '[]',
  created_at text not null,
  check (category_id is not null or tag_ids <> '[]')
) strict;

create table recurring (
  id text primary key,
  kind text not null check (kind in ('income', 'expense')),
  amount integer not null check (amount > 0),
  currency text not null default 'PEN' check (currency in ('PEN', 'USD')),
  counterparty text,
  note text,
  category_id text references categories(id) on delete set null,
  day_of_month integer not null check (day_of_month between 1 and 31),
  start_period text not null,
  end_period text,
  ended_at text,
  created_at text not null,
  updated_at text not null
) strict;

-- Archivos y correos que entraron a Caudal. El texto queda aquí para que un
-- parser lo lea o, si ninguno lo reconoce, lo interprete el agente del usuario.
create table documents (
  id text primary key,
  source text not null check (source in ('file', 'email')),
  -- Id del mensaje en el buzón, o sha256 del archivo: volver a traerlo no duplica.
  external_id text not null unique,
  filename text,
  content_type text not null,
  sender text,
  subject text,
  received_at text not null,
  body text not null default '',
  -- Ruta relativa a la carpeta de datos cuando se conserva el original.
  path text,
  status text not null check (status in ('needs_agent', 'proposed', 'done', 'ignored', 'failed')),
  matched_by text,
  error text,
  created_at text not null
) strict;
create index documents_status_idx on documents (status, received_at desc);

create table movements (
  id text primary key,
  kind text not null check (kind in ('income', 'expense')),
  amount integer not null check (amount > 0),
  currency text not null default 'PEN' check (currency in ('PEN', 'USD')),
  source text not null default 'manual'
    check (source in ('manual', 'email', 'android_notification', 'statement', 'agent')),
  provider text,
  counterparty text,
  note text,
  category_id text references categories(id) on delete set null,
  occurred_at text not null,
  created_at text not null,
  -- null = sigue en "Por revisar". Revisar nunca cambia los totales.
  reviewed_at text,
  -- No contabilizable: aparece en la lista pero no suma en ningún total.
  excluded_at text,
  excluded_reason text check (excluded_reason in ('card_payment', 'own_transfer')),
  -- El usuario lo volvió a contar a mano: la detección automática ya no lo toca.
  reincluded_at text,
  -- Solo para dólares. Se guarda la tasa, nunca el monto convertido.
  fx_rate integer check (fx_rate > 0),
  fx_rate_date text,
  fx_rate_source text,
  recurring_id text references recurring(id) on delete set null,
  recurring_period text,
  document_id text references documents(id) on delete set null,
  document_row integer not null default 0,
  statement_ref text,
  statement_row integer,
  -- Salida de la que este ingreso es el espejo (transferencia propia).
  transfer_of text references movements(id) on delete cascade
) strict;
create index movements_occurred_idx on movements (occurred_at desc, id desc);
create index movements_unreviewed_idx on movements (occurred_at desc) where reviewed_at is null;
create unique index movements_recurring_idx on movements (recurring_id, recurring_period) where recurring_id is not null;
create unique index movements_document_idx on movements (document_id, document_row) where document_id is not null;
create unique index movements_statement_idx on movements (statement_ref, statement_row) where statement_ref is not null;
create unique index movements_transfer_idx on movements (transfer_of) where transfer_of is not null;

create table movement_tags (
  movement_id text not null references movements(id) on delete cascade,
  tag_id text not null references tags(id) on delete cascade,
  primary key (movement_id, tag_id)
) strict, without rowid;
create index movement_tags_tag_idx on movement_tags (tag_id);

create table attachments (
  id text primary key,
  movement_id text not null references movements(id) on delete cascade,
  filename text not null,
  content_type text not null,
  size_bytes integer not null check (size_bytes > 0),
  path text not null unique,
  created_at text not null
) strict;
create index attachments_movement_idx on attachments (movement_id);

create table exchange_rates (
  rate_date text not null,
  source text not null default 'sunat',
  buy integer not null check (buy > 0),
  sell integer not null check (sell > 0),
  fetched_at text not null,
  primary key (rate_date, source)
) strict;

-- Buzones conectados. Los tokens NO están aquí: viven en el llavero del sistema.
create table mailboxes (
  id text primary key,
  provider text not null check (provider in ('gmail', 'outlook')),
  email text not null,
  created_at text not null,
  last_sync_at text,
  synced_through text,
  needs_reauth_at text,
  last_sync_error text,
  unique (provider, email)
) strict;

create table email_ignore_rules (
  id text primary key,
  from_domain text not null,
  subject_contains text not null,
  note text,
  created_at text not null
) strict;

-- Lo que un agente propone. Nada de esto cuenta hasta que el usuario lo aprueba.
create table proposals (
  id text primary key,
  batch_id text not null,
  kind text not null check (kind in ('movement', 'categorize', 'rule')),
  payload text not null,
  reason text,
  agent text,
  document_id text references documents(id) on delete cascade,
  status text not null default 'pending' check (status in ('pending', 'approved', 'rejected')),
  -- Movimiento o regla que resultó al aprobar.
  result_id text,
  created_at text not null,
  decided_at text
) strict;
create index proposals_status_idx on proposals (status, created_at);

-- Impuestos (4ta categoría) -------------------------------------------------

create table tax_parameters (
  year integer primary key,
  uit_value integer not null check (uit_value > 0)
) strict;

create table merchant_deductions (
  merchant text primary key,
  -- null = el usuario dijo que no es deducible (evita volver a preguntar).
  concept text check (concept in (
    'restaurantes_hoteles', 'servicios_medicos', 'servicios_profesionales', 'alquiler', 'essalud_hogar')),
  created_at text not null
) strict;

create table tax_payments (
  period text primary key,
  amount integer not null check (amount >= 0),
  paid_on text not null,
  source text not null default 'manual' check (source in ('manual', 'sunat')),
  sunat_reference text,
  formulario text,
  tributo text,
  verified_at text,
  -- Partes pagadas [{reference, amount, paidOn}]; `amount` es siempre su suma.
  sunat_parts text,
  created_at text not null
) strict;

create table tax_suspensions (
  year integer primary key check (year between 2000 and 2100),
  granted_on text not null,
  updated_at text not null
) strict;

create table rhe_receipts (
  id text primary key,
  serie_numero text not null unique,
  issued_on text not null,
  status text not null,
  cancelled integer not null default 0,
  client_doc_type text,
  client_doc_number text,
  client_name text,
  currency text not null default 'PEN' check (currency in ('PEN', 'USD')),
  gross_amount integer not null,
  income_tax_withheld integer not null default 0,
  net_amount integer not null,
  raw text not null default '{}',
  movement_id text references movements(id) on delete set null,
  movement_created integer not null default 0,
  first_seen_at text not null,
  updated_at text not null
) strict;
create index rhe_receipts_issued_idx on rhe_receipts (issued_on desc);
create unique index rhe_receipts_movement_idx on rhe_receipts (movement_id) where movement_id is not null;

create table rhe_drafts (
  id text primary key,
  movement_id text references movements(id) on delete set null,
  client_doc_type text not null check (client_doc_type in ('RUC', 'DNI', 'SIN_DOCUMENTO')),
  client_doc_number text,
  client_name text not null,
  description text not null,
  gross_amount integer not null check (gross_amount > 0),
  withholding integer not null,
  status text not null default 'pending' check (status in ('pending', 'emitted', 'discarded')),
  serie_numero text,
  created_at text not null,
  updated_at text not null
) strict;

-- Apartados -------------------------------------------------------------------

create table allocations (
  id text primary key,
  name text not null check (length(trim(name)) between 1 and 60),
  percent integer not null default 0 check (percent between 0 and 10000),
  enabled integer not null default 1,
  starts_on text not null,
  income_scope text not null default 'all' check (income_scope in ('all', 'rh_only')),
  rh_tax_first integer not null default 0,
  rh_tax_percent integer not null default 800 check (rh_tax_percent >= 0 and rh_tax_percent < 10000),
  excluded_income_category_ids text not null default '[]',
  payment_category_ids text not null default '[]',
  payment_counterparty_patterns text not null default '[]',
  receipt_concepts text not null default '[]',
  count_sunat_payments integer not null default 0,
  sort_order integer not null default 0,
  created_at text not null,
  updated_at text not null
) strict;
create unique index allocations_name_idx on allocations (name collate nocase);

create table allocation_marks (
  allocation_id text not null references allocations(id) on delete cascade,
  period text not null,
  currency text not null default 'PEN' check (currency in ('PEN', 'USD')),
  amount integer not null check (amount > 0),
  note text,
  created_at text not null,
  primary key (allocation_id, period, currency)
) strict;

create table donation_receipts (
  id text primary key,
  document_id text unique references documents(id) on delete set null,
  issuer text not null,
  receipt_number text not null,
  received_on text not null,
  currency text not null default 'PEN' check (currency in ('PEN', 'USD')),
  total integer not null check (total > 0),
  -- [{"concept": "Diezmo", "amount": "151.00"}, ...]; la suma es `total`.
  lines text not null,
  linked_movement_id text references movements(id) on delete set null,
  created_at text not null,
  unique (issuer, receipt_number)
) strict;

-- Por cobrar ------------------------------------------------------------------

create table receivables (
  id text primary key,
  counterparty text not null,
  description text,
  currency text not null default 'PEN' check (currency in ('PEN', 'USD')),
  category_id text references categories(id) on delete set null,
  rhe_draft_id text references rhe_drafts(id) on delete set null,
  rhe_receipt_id text references rhe_receipts(id) on delete set null,
  created_at text not null,
  closed_at text,
  updated_at text not null
) strict;

create table receivable_installments (
  id text primary key,
  receivable_id text not null references receivables(id) on delete cascade,
  position integer not null,
  due_on text not null,
  amount integer not null check (amount > 0),
  promised_on text,
  unique (receivable_id, position)
) strict;

create table receivable_payments (
  id text primary key,
  receivable_id text not null references receivables(id) on delete cascade,
  movement_id text not null unique references movements(id) on delete cascade,
  amount integer not null check (amount > 0),
  created_at text not null
) strict;
create index receivable_payments_receivable_idx on receivable_payments (receivable_id);

-- Correcciones manuales al agrupado del reporte de Personas.
create table person_links (
  id text primary key,
  alias_key text not null,
  person_key text not null,
  kind text not null check (kind in ('merge', 'split')),
  created_at text not null,
  unique (alias_key, person_key, kind)
) strict;

insert into tax_parameters (year, uit_value) values (2024, 515000), (2025, 535000), (2026, 550000);
