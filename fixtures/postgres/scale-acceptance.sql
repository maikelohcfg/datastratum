-- Applied only to the benchmark's freshly seeded database. Its table and roles
-- disappear when the disposable TLS server exits.
GRANT SELECT ON public.orders, public.customers TO ds_scale_writer;
GRANT SELECT ON public.orders TO ds_scale_peer;
GRANT UPDATE (status) ON public.orders TO ds_scale_writer, ds_scale_peer;

CREATE SCHEMA ds_scale_evidence;
CREATE TABLE ds_scale_evidence.changes (
    seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    actor name NOT NULL, transaction_id xid8 NOT NULL, order_id bigint NOT NULL,
    before_status text NOT NULL, after_status text NOT NULL
);
CREATE FUNCTION ds_scale_evidence.record_status() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    INSERT INTO ds_scale_evidence.changes(actor, transaction_id, order_id, before_status, after_status)
        VALUES (session_user, pg_current_xact_id(), OLD.id, OLD.status, NEW.status);
    RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION ds_scale_evidence.record_status() FROM PUBLIC;
CREATE TRIGGER record_status AFTER UPDATE OF status ON public.orders
    FOR EACH ROW EXECUTE FUNCTION ds_scale_evidence.record_status();

-- Give the export a repeatable observation point after its first batches reach
-- disk. Its snapshot is REPEATABLE READ. Ordinary grid reads use READ COMMITTED.
-- The same policy permits every fixture row before and after the gate.
CREATE FUNCTION ds_scale_evidence.await_export() RETURNS boolean
LANGUAGE plpgsql VOLATILE SET search_path = pg_catalog AS $$
BEGIN
    PERFORM pg_advisory_xact_lock_shared(74041, 17);
    RETURN true;
END
$$;
REVOKE ALL ON FUNCTION ds_scale_evidence.await_export() FROM PUBLIC;
GRANT USAGE ON SCHEMA ds_scale_evidence TO ds_scale_writer;
GRANT EXECUTE ON FUNCTION ds_scale_evidence.await_export() TO ds_scale_writer;
ALTER TABLE public.orders ENABLE ROW LEVEL SECURITY;
CREATE POLICY browse_orders ON public.orders FOR SELECT TO ds_scale_writer USING (
    CASE WHEN id = 16385 AND current_setting('transaction_isolation') = 'repeatable read'
         THEN ds_scale_evidence.await_export() ELSE true END
);
CREATE POLICY observe_orders ON public.orders FOR SELECT TO ds_scale_peer USING (true);
CREATE POLICY edit_status ON public.orders FOR UPDATE TO ds_scale_writer, ds_scale_peer
    USING (true) WITH CHECK (true);
CLUSTER public.orders USING orders_pkey;
ANALYZE public.orders;
