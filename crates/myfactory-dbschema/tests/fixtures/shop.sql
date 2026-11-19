-- Tienda: un monolito con clientes, pedidos, catálogo y auditoría.
SET client_encoding = 'UTF8';
\connect shop

CREATE TYPE public.order_status AS ENUM ('draft', 'confirmed', 'cancelled');

CREATE FUNCTION public.touch() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  NEW.updated_at := now(); -- un ; dentro del cuerpo
  RETURN NEW;
END;
$$;

CREATE TABLE public.customers (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    email character varying(255) NOT NULL UNIQUE,
    name text,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE public.products (
    sku text NOT NULL,
    warehouse text NOT NULL,
    price numeric(10,2) NOT NULL CHECK (price >= 0),
    CONSTRAINT products_pkey PRIMARY KEY (sku, warehouse)
);

CREATE TABLE public.orders (
    id bigint NOT NULL,
    customer_id bigint NOT NULL REFERENCES public.customers(id) ON DELETE CASCADE,
    status public.order_status DEFAULT 'draft'::public.order_status NOT NULL,
    total numeric(12,2)
);

CREATE TABLE public.order_lines (
    order_id bigint NOT NULL,
    pos integer NOT NULL,
    sku text NOT NULL,
    warehouse text NOT NULL,
    quantity integer NOT NULL
);

CREATE TABLE public.audit_log (
    id bigserial PRIMARY KEY,
    happened_at timestamp with time zone NOT NULL,
    payload jsonb
);

ALTER TABLE ONLY public.orders
    ADD CONSTRAINT orders_pkey PRIMARY KEY (id);
ALTER TABLE ONLY public.order_lines
    ADD CONSTRAINT order_lines_pkey PRIMARY KEY (order_id, pos);
ALTER TABLE ONLY public.order_lines
    ADD CONSTRAINT order_lines_order_fk FOREIGN KEY (order_id) REFERENCES public.orders(id) ON DELETE CASCADE;
ALTER TABLE ONLY public.order_lines
    ADD CONSTRAINT order_lines_product_fk FOREIGN KEY (sku, warehouse) REFERENCES public.products(sku, warehouse);
ALTER TABLE public.orders OWNER TO shop;

CREATE INDEX orders_customer_idx ON public.orders USING btree (customer_id);
CREATE UNIQUE INDEX customers_lower_email ON public.customers (lower(email));

CREATE VIEW public.customer_totals AS
 SELECT c.id, sum(o.total) AS total
   FROM public.customers c
   JOIN public.orders o ON o.customer_id = c.id
  GROUP BY c.id;

COMMENT ON TABLE public.orders IS 'Pedidos de los clientes';
COMMENT ON COLUMN public.orders.total IS 'Con impuestos';

CREATE TRIGGER orders_touch BEFORE UPDATE ON public.orders FOR EACH ROW EXECUTE FUNCTION public.touch();
GRANT SELECT ON public.orders TO reporting;
