-- SPDX-FileCopyrightText: Copyright Logically Magic Inc. <hello@logicallymagic.com>
-- SPDX-FileCopyrightText: Copyright Hamid Jahanzad <Hamid@Jahanzad.com>
-- SPDX-FileCopyrightText: Copyright Contributors to the OpenFin8:AU
-- SPDX-License-Identifier: Apache-2.0

-- OpenFin8:AU - the service's own schema `openfin8_au` (schema-per-service):
-- openfin8_au domain tables + openfin8_au.outbox / openfin8_au.audit_journal
-- producer tables, all FORCE-RLS env-scoped (provider_profiles and
-- discovery_outages are the public cross-env catalog surfaces - no RLS by
-- design, the CA/EU v2 convergence).
--
-- THE SHARING-ARRANGEMENT MODEL (openfin8-au DESIGN.md §3): a CDR consent is
-- an ARRANGEMENT with an id (`CDR Arrangement ID`): collection/disclosure
-- permissions, an explicit duration, revocation rights, and the **90-day
-- reauthorisation rule**. Expiry NEVER extends silently - the consumer
-- reauthorises or sharing stops; the reauthorisation deadline drives the
-- state machine.
--
-- The kernel consent states render over the CDR arrangement states:
--   awaiting_authorization <- staged by the ADR (pre-PAR)
--   active                 <- the sharing arrangement (authorised)
--   expired                <- the 90-day reauthorisation window elapsed
--   revoked                <- `POST /cdrArrangement` or the dashboard action
--
-- Both revocation paths land on the SAME terminal record: the TPP-facing
-- `POST /cdrArrangement` endpoint and the consumer dashboard action are two
-- doors into one invariant (revocation honored on the very next call).

CREATE SCHEMA IF NOT EXISTS openfin8_au;

-- ── The PROVIDER grant ledger: the sharing arrangement ───────────────
CREATE TABLE IF NOT EXISTS openfin8_au.arrangements (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    -- The CDR Arrangement ID the ADR holds and presents at the data calls.
    arrangement_id      UUID NOT NULL UNIQUE,
    env_id              UUID NOT NULL,
    -- The consumer (the PPID subject; NULL until the authorisation lands).
    customer_id         UUID,
    -- The ADR identity: the CDR Register brand + software product.
    recipient_brand_id      TEXT,
    software_product_id     TEXT NOT NULL,
    -- The data holder's own brand (the PPID pairing's other half).
    data_holder_brand_id    TEXT NOT NULL,
    -- Sector-agnostic by legislation: banking first; energy/telco follow as
    -- profile data - never a schema change.
    sector              TEXT NOT NULL DEFAULT 'banking'
                        CHECK (sector IN ('banking', 'energy', 'telco', 'non_bank_lending')),
    -- The arrangement state (the kernel consent machine rendered for CDR):
    status              TEXT NOT NULL DEFAULT 'awaiting_authorization'
                        CHECK (status IN ('awaiting_authorization', 'active',
                                          'expired', 'revoked')),
    -- The CDR Data Language permissions requested (bank:accounts.basic:read,
    -- common:customer.basic:read, ...) - a CSDF vocabulary over the same
    -- filter engine.
    permissions         TEXT[] NOT NULL DEFAULT '{}',
    -- The sharing duration the consumer chose (the CDR maximum is 12 months;
    -- 90 days is the reauthorisation cadence - see reauth_due_at).
    sharing_duration_days INTEGER NOT NULL DEFAULT 90
                        CHECK (sharing_duration_days > 0 AND sharing_duration_days <= 365),
    -- The claimed Level of Assurance (the CDR identity assurance framework:
    -- LoA 2/3/4). Recorded on the arrangement and ENFORCED at reauthorisation.
    loa                 TEXT NOT NULL DEFAULT 'loa3'
                        CHECK (loa IN ('loa2', 'loa3', 'loa4')),
    -- The pairwise pseudonymous identifier for (recipient brand, data holder).
    -- No raw identifier ever crosses the boundary.
    ppid                TEXT,
    -- THE INTENT: the staged arrangement request serialized verbatim (the
    -- data clusters + duration the ADR POSTed) - the authorisation journey
    -- and the data calls resolve everything from it.
    intent_payload      JSONB NOT NULL DEFAULT '{}',
    -- The CDR Register accreditation snapshot at authorisation time (the
    -- trust anchor's verdict is recorded, never re-derived silently).
    register_snapshot   JSONB NOT NULL DEFAULT '{}',
    authorised_at       TIMESTAMPTZ,
    -- The 90-day reauthorisation deadline: `authorised_at + 90 days`. When
    -- this elapses without reauthorisation the state becomes `expired` and
    -- sharing stops - the window NEVER extends silently.
    reauth_due_at       TIMESTAMPTZ,
    -- The arrangement's own expiry (`authorised_at + sharing_duration_days`).
    expires_at          TIMESTAMPTZ,
    revoked_at          TIMESTAMPTZ,
    -- Who revoked: `adr` (POST /cdrArrangement) | `consumer` (dashboard) |
    -- `expiry` (the reauthorisation sweep).
    revoked_by          TEXT
                        CHECK (revoked_by IS NULL OR revoked_by IN ('adr', 'consumer', 'expiry')),
    revocation_reason   TEXT,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_openfin8_au_arrangements_env
    ON openfin8_au.arrangements (env_id);
CREATE INDEX IF NOT EXISTS idx_openfin8_au_arrangements_customer
    ON openfin8_au.arrangements (customer_id);
CREATE INDEX IF NOT EXISTS idx_openfin8_au_arrangements_status
    ON openfin8_au.arrangements (status);
CREATE INDEX IF NOT EXISTS idx_openfin8_au_arrangements_brand
    ON openfin8_au.arrangements (recipient_brand_id);
-- The reauthorisation sweep's window (the 90-day rule's index).
CREATE INDEX IF NOT EXISTS idx_openfin8_au_arrangements_reauth_due
    ON openfin8_au.arrangements (reauth_due_at)
    WHERE status = 'active';

-- ── The PPID map (pairwise pseudonymous identifiers) ─────────────────
-- The PPID is derived deterministically per (recipient brand, data holder,
-- consumer) and persisted so the pairing is stable, auditable, and never
-- re-derived by a different code path. A revoked arrangement keeps its PPID
-- row (the pairing is permanent - the pseudonym is not a secret).
CREATE TABLE IF NOT EXISTS openfin8_au.ppid_map (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    env_id              UUID NOT NULL,
    recipient_brand_id  TEXT NOT NULL,
    data_holder_brand_id TEXT NOT NULL,
    customer_id         UUID NOT NULL,
    ppid                TEXT NOT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (env_id, recipient_brand_id, data_holder_brand_id, customer_id)
);

CREATE INDEX IF NOT EXISTS idx_openfin8_au_ppid_env ON openfin8_au.ppid_map (env_id);

-- ── The 90-day reauthorisation notices (the CX obligation's ledger) ──
-- The data holder MUST notify the consumer before the reauthorisation
-- deadline. One row per (arrangement, kind); `delivered_at` is set by the
-- notification worker, `acknowledged_at` by the consumer's dashboard action.
CREATE TABLE IF NOT EXISTS openfin8_au.reauthorisation_notices (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    env_id          UUID NOT NULL,
    arrangement_id  UUID NOT NULL REFERENCES openfin8_au.arrangements(arrangement_id) ON DELETE CASCADE,
    -- 'ninety_day' (the pre-deadline reminder) | 'expired' (sharing stopped).
    kind            TEXT NOT NULL CHECK (kind IN ('ninety_day', 'expired')),
    due_at          TIMESTAMPTZ NOT NULL,
    delivered_at    TIMESTAMPTZ,
    acknowledged_at TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (arrangement_id, kind)
);

CREATE INDEX IF NOT EXISTS idx_openfin8_au_reauth_notices_env
    ON openfin8_au.reauthorisation_notices (env_id);
CREATE INDEX IF NOT EXISTS idx_openfin8_au_reauth_notices_undelivered
    ON openfin8_au.reauthorisation_notices (due_at)
    WHERE delivered_at IS NULL;

-- ── The RECIPIENT registry (the recipient tenant's own bookkeeping) ──
-- The two-ledger model (unchanged): the recipient keeps its own per-data-
-- holder client registry, keyed by the CDR Register's brand + software
-- product identity (never a raw OAuth client secret - PAR + PKCE + mTLS).
CREATE TABLE IF NOT EXISTS openfin8_au.recipients (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    env_id              UUID NOT NULL,
    name                TEXT NOT NULL,
    client_id           TEXT NOT NULL,
    data_holder_brand_id TEXT NOT NULL,
    -- The CDR Register identities (the trust anchor's own keys).
    brand_id            TEXT,
    software_product_id TEXT,
    -- The ACCC accreditation number recorded from the Register.
    accreditation_number TEXT,
    status              TEXT NOT NULL DEFAULT 'active'
                        CHECK (status IN ('active', 'suspended', 'revoked')),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (env_id, client_id, data_holder_brand_id)
);

CREATE INDEX IF NOT EXISTS idx_openfin8_au_recipients_env ON openfin8_au.recipients (env_id);

CREATE TABLE IF NOT EXISTS openfin8_au.recipient_consents (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    env_id          UUID NOT NULL,
    customer_id     UUID NOT NULL,
    data_holder_brand_id TEXT NOT NULL,
    data_holder_name     TEXT,
    status          TEXT NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending', 'awaiting_authorization', 'active',
                                      'expired', 'revoked')),
    permissions     TEXT[] NOT NULL DEFAULT '{}',
    selected_account_ids TEXT[] NOT NULL DEFAULT '{}',
    arrangement_id  UUID,
    token_ref       TEXT,
    refresh_ref     TEXT,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_openfin8_au_rcpt_consents_env
    ON openfin8_au.recipient_consents (env_id);
CREATE INDEX IF NOT EXISTS idx_openfin8_au_rcpt_consents_customer
    ON openfin8_au.recipient_consents (customer_id);

-- ── The provider catalog (the public cross-env registry - NO RLS) ────
CREATE TABLE IF NOT EXISTS openfin8_au.provider_profiles (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    env_id          UUID NOT NULL,
    provider_name   TEXT NOT NULL,
    issuer_url      TEXT NOT NULL,
    -- The CDR standards version this data holder serves (v1.36.0 line).
    cdr_version     TEXT NOT NULL DEFAULT '1.36.0',
    -- The sectors this data holder serves (banking first; energy/telco are
    -- profile data, not a new architecture).
    sectors         TEXT[] NOT NULL DEFAULT '{banking}',
    status          TEXT NOT NULL DEFAULT 'active',
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (env_id, provider_name)
);

-- ── Discovery: the outage schedule (the common discovery surface) ────
-- Public cross-env (the discovery endpoints are unauthenticated by the CDR
-- standards - `GET /cds-au/v1/discovery/outages`).
CREATE TABLE IF NOT EXISTS openfin8_au.discovery_outages (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    env_id          UUID NOT NULL,
    -- The affected endpoint family (e.g. /cds-au/v1/banking/accounts).
    endpoint        TEXT NOT NULL,
    -- The outage window (the CDR outage document's expected start/end).
    expected_start  TIMESTAMPTZ NOT NULL,
    expected_end    TIMESTAMPTZ,
    is_partial      BOOLEAN NOT NULL DEFAULT FALSE,
    explanation     TEXT,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_openfin8_au_outages_env
    ON openfin8_au.discovery_outages (env_id);

-- ── The producer tables (the platform contract: outbox + audit) ──────
-- Generated from sentin8-outbox::outbox_table_sql("openfin8_au") - the
-- outbox lives in the service's OWN leaf schema, matching the relay's
-- notify channel and the search_path-derived table name the SDK's
-- insert_outbox_row targets.
CREATE TABLE IF NOT EXISTS openfin8_au.outbox (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    env_id          UUID NOT NULL,
    event_type      TEXT NOT NULL,
    stream_family   TEXT NOT NULL,
    payload         JSONB NOT NULL,
    publisher_id_token  TEXT,
    publisher_subject   TEXT,
    relayed         BOOLEAN NOT NULL DEFAULT false,
    relayed_at      TIMESTAMPTZ,
    relay_attempts  INT NOT NULL DEFAULT 0,
    next_retry_at   TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_openfin8_au_outbox_unrelayed
    ON openfin8_au.outbox (created_at) WHERE relayed = false;
ALTER TABLE openfin8_au.outbox ENABLE ROW LEVEL SECURITY;
ALTER TABLE openfin8_au.outbox FORCE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS outbox_select ON openfin8_au.outbox;
CREATE POLICY outbox_select ON openfin8_au.outbox FOR SELECT
    USING (sentin8_context_initialized() AND env_id = sentin8_current_env_id());
DROP POLICY IF EXISTS outbox_insert ON openfin8_au.outbox;
CREATE POLICY outbox_insert ON openfin8_au.outbox FOR INSERT
    WITH CHECK (sentin8_context_initialized() AND env_id = sentin8_current_env_id());
DROP POLICY IF EXISTS outbox_update ON openfin8_au.outbox;
CREATE POLICY outbox_update ON openfin8_au.outbox FOR UPDATE
    USING (sentin8_context_initialized() AND env_id = sentin8_current_env_id());
CREATE OR REPLACE FUNCTION openfin8_au.openfin8_au_notify_outbox() RETURNS TRIGGER
LANGUAGE plpgsql AS $fn$
BEGIN
    PERFORM pg_notify('openfin8_au_outbox_changed', '');
    RETURN NEW;
END;
$fn$;
DROP TRIGGER IF EXISTS openfin8_au_outbox_notify_trigger ON openfin8_au.outbox;
CREATE TRIGGER openfin8_au_outbox_notify_trigger
    AFTER INSERT ON openfin8_au.outbox
    FOR EACH ROW
    EXECUTE FUNCTION openfin8_au.openfin8_au_notify_outbox();

CREATE TABLE IF NOT EXISTS openfin8_au.audit_journal (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    env_id          UUID NOT NULL,
    action          TEXT NOT NULL DEFAULT 'unknown',
    target_resource_type  TEXT,
    target_resource_id    TEXT,
    actor_user_id         TEXT,
    actor_subject_type    TEXT,
    severity        TEXT NOT NULL DEFAULT 'info',
    correlation_id  TEXT,
    before_state    JSONB,
    after_state     JSONB,
    details         JSONB,
    pushed          BOOLEAN NOT NULL DEFAULT FALSE,
    pushed_at       TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_openfin8_au_audit_unpushed
    ON openfin8_au.audit_journal (pushed)
    WHERE NOT pushed;

-- ── RLS: FORCE on every tenant-scoped table; env_id-pinned policies ──
DO $$
DECLARE
    t TEXT;
BEGIN
    FOREACH t IN ARRAY ARRAY[
        'arrangements', 'ppid_map', 'reauthorisation_notices',
        'recipients', 'recipient_consents'
    ]
    LOOP
        EXECUTE format('ALTER TABLE openfin8_au.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE openfin8_au.%I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('DROP POLICY IF EXISTS %I ON openfin8_au.%I', t || '_dml', t);
        EXECUTE format(
            'CREATE POLICY %I ON openfin8_au.%I FOR ALL
             USING (env_id = sentin8_current_env_id() OR sentin8_is_env_admin())
             WITH CHECK (env_id = sentin8_current_env_id() OR sentin8_is_env_admin())',
            t || '_dml', t);
    END LOOP;
END $$;

DO $$
DECLARE
    t TEXT;
BEGIN
    FOREACH t IN ARRAY ARRAY['outbox', 'audit_journal']
    LOOP
        EXECUTE format('ALTER TABLE openfin8_au.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('ALTER TABLE openfin8_au.%I FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('DROP POLICY IF EXISTS %I ON openfin8_au.%I', t || '_dml', t);
        EXECUTE format(
            'CREATE POLICY %I ON openfin8_au.%I FOR ALL
             USING (env_id = sentin8_current_env_id() OR sentin8_is_env_admin())
             WITH CHECK (env_id = sentin8_current_env_id() OR sentin8_is_env_admin())',
            t || '_dml', t);
    END LOOP;
END $$;

-- provider_profiles + discovery_outages: the public cross-env surfaces -
-- NO RLS (discovery is unauthenticated per the CDR standards).
ALTER TABLE openfin8_au.provider_profiles NO FORCE ROW LEVEL SECURITY;
ALTER TABLE openfin8_au.provider_profiles DISABLE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS provider_profiles_select ON openfin8_au.provider_profiles;
DROP POLICY IF EXISTS provider_profiles_insert ON openfin8_au.provider_profiles;
DROP POLICY IF EXISTS provider_profiles_update ON openfin8_au.provider_profiles;
DROP POLICY IF EXISTS provider_profiles_delete ON openfin8_au.provider_profiles;

ALTER TABLE openfin8_au.discovery_outages NO FORCE ROW LEVEL SECURITY;
ALTER TABLE openfin8_au.discovery_outages DISABLE ROW LEVEL SECURITY;

-- Per-service role grants + search_path (F1 - §4.3e):
-- The service connects via its own PostgreSQL role (openfin8_au_service,
-- created by `sentin8-cli vertical enroll` from this service's
-- --print-registration --section=pg_roles). RLS only ENFORCES when the
-- service does NOT bypass it. These grants give the role table access; the
-- RLS policies scope the rows.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'openfin8_au_service') THEN
        ALTER ROLE openfin8_au_service SET search_path = openfin8_au, public;
        GRANT USAGE ON SCHEMA openfin8_au TO openfin8_au_service;
        GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA openfin8_au
            TO openfin8_au_service;
        GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA openfin8_au
            TO openfin8_au_service;
    END IF;
END $$;
