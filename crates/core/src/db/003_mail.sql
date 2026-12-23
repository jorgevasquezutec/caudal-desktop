-- De qué remitentes ya se leyó todo el historial de cada buzón. A los que se
-- agreguen después les falta esa lectura.
alter table mailboxes add column senders text not null default '[]';
