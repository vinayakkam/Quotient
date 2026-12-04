-- Demo seed data for a hardware, plumbing and electrical shop (docs/plan.md §9, P2/T2).
-- Prices in paise, GST in basis points (see schema.sql).
-- Demo hooks: SKUs with stock_qty 0 exercise the out-of-stock / substitute path;
-- several "pipe" products in different colours exercise the ambiguous-item path.

INSERT INTO products (id, name, sku, unit, price_paise, gst_rate_bps, stock_qty, category) VALUES
    -- Pipes
    (1,  'PVC Pipe 1/2 inch, 3 m, white',      'PIPE-PVC-050-WH', 'pcs',   18000, 1800, 120, 'pipes'),
    (2,  'PVC Pipe 3/4 inch, 3 m, white',      'PIPE-PVC-075-WH', 'pcs',   24000, 1800,  80, 'pipes'),
    (3,  'PVC Pipe 1 inch, 3 m, white',        'PIPE-PVC-100-WH', 'pcs',   32000, 1800,   0, 'pipes'),
    (4,  'CPVC Pipe 1 inch, 3 m, cream',       'PIPE-CPVC-100-CR','pcs',   46000, 1800,  35, 'pipes'),
    (5,  'Garden Hose 1/2 inch, 15 m, blue',   'PIPE-HOSE-050-BL','pcs',   65000, 1800,  18, 'pipes'),
    (6,  'Electrical Conduit 20 mm, 3 m, blue','PIPE-COND-20-BL', 'pcs',    9500, 1800, 200, 'pipes'),
    -- Fittings
    (7,  'PVC Elbow 1/2 inch',                 'FIT-ELB-050',     'pcs',     800, 1800, 500, 'fittings'),
    (8,  'PVC Elbow 1 inch',                   'FIT-ELB-100',     'pcs',    1500, 1800, 300, 'fittings'),
    (9,  'PVC Tee 1/2 inch',                   'FIT-TEE-050',     'pcs',    1000, 1800, 400, 'fittings'),
    (10, 'Brass Ball Valve 1/2 inch',          'FIT-VLV-050-BR',  'pcs',   28000, 1800,  40, 'fittings'),
    (11, 'PVC Solvent Cement 100 ml',          'FIT-SOLV-100',    'pcs',    9000, 1800,  60, 'fittings'),
    -- Electrical
    (12, 'Copper Wire 1.5 sq mm, 90 m coil',   'ELEC-WIRE-15',    'coil', 145000, 1800,  25, 'electrical'),
    (13, 'Copper Wire 2.5 sq mm, 90 m coil',   'ELEC-WIRE-25',    'coil', 225000, 1800,   0, 'electrical'),
    (14, 'Copper Wire 4 sq mm, 90 m coil',     'ELEC-WIRE-40',    'coil', 360000, 1800,  10, 'electrical'),
    (15, 'Modular Switch 6A',                  'ELEC-SW-6A',      'pcs',    4500, 1800, 250, 'electrical'),
    (16, 'Modular Socket 16A',                 'ELEC-SKT-16A',    'pcs',   12000, 1800, 120, 'electrical'),
    (17, 'MCB 32A Single Pole',                'ELEC-MCB-32',     'pcs',   22000, 1800,  45, 'electrical'),
    (18, 'LED Bulb 9W',                        'ELEC-LED-9W',     'pcs',    9900, 1200, 300, 'electrical'),
    (19, 'LED Bulb 12W',                       'ELEC-LED-12W',    'pcs',   13900, 1200,   0, 'electrical'),
    -- Paint
    (20, 'Wall Putty 20 kg',                   'PNT-PUTTY-20',    'bag',   85000, 1800,  30, 'paint'),
    (21, 'Interior Emulsion 10 L, white',      'PNT-EMUL-10-WH',  'can',  320000, 1800,  12, 'paint'),
    (22, 'Exterior Emulsion 10 L, white',      'PNT-EXT-10-WH',   'can',  420000, 1800,   8, 'paint'),
    (23, 'Enamel Paint 1 L, blue',             'PNT-ENAM-1-BL',   'can',   38000, 1800,  20, 'paint'),
    -- Building material
    (24, 'OPC Cement 53 Grade, 50 kg',         'BLD-CEM-OPC53',   'bag',   42000, 2800, 150, 'building'),
    (25, 'PPC Cement, 50 kg',                  'BLD-CEM-PPC',     'bag',   39000, 2800,   0, 'building'),
    (26, 'TMT Bar 12 mm',                      'BLD-TMT-12',      'kg',     6500, 1800, 2000, 'building'),
    (27, 'Binding Wire',                       'BLD-BIND-WIRE',   'kg',     9000, 1800, 100, 'building'),
    -- Tools
    (28, 'Measuring Tape 5 m',                 'TOOL-TAPE-5',     'pcs',   18000, 1800,  40, 'tools'),
    (29, 'Hacksaw Frame with Blade',           'TOOL-HACKSAW',    'pcs',   32000, 1800,  15, 'tools'),
    (30, 'PTFE Thread Seal Tape',              'TOOL-PTFE-TAPE',  'pcs',    2500, 1800, 600, 'tools');

INSERT INTO customers (id, name, phone, notes) VALUES
    (1,  'Ramesh Patil',         '+919820011001', 'Plumbing contractor, buys weekly'),
    (2,  'Sunita Electricals',   '+919820011002', 'Electrician shop, pays by UPI'),
    (3,  'Anil Kumar',           '+919820011003', NULL),
    (4,  'Shree Ganesh Builders','+919820011004', 'Site orders, large cement quantities'),
    (5,  'Fatima Shaikh',        '+919820011005', 'Home renovation'),
    (6,  'Vikram Reddy',         '+919820011006', NULL),
    (7,  'Lakshmi Hardware',     '+919820011007', 'Reseller, asks for bulk discount'),
    (8,  'Joseph D''Souza',      '+919820011008', 'Painter'),
    (9,  'Priya Nair',           '+919820011009', NULL),
    (10, 'Harpreet Singh',       '+919820011010', 'Slow payer, send reminders');

-- One per demo scenario (docs/plan.md §11), plus a duplicate and a mixed-language message.
INSERT INTO enquiries (id, customer_id, raw_text) VALUES
    (1, 1,  'Need 20 PVC pipe half inch, 30 elbow half inch and 2 solvent cement. Please send rate.'),
    (2, 2,  'Send quote for 5 coils 2.5 sq mm wire and 50 modular switches 6A'),
    (3, 5,  'Bhaiya blue pipe chahiye, 10 piece'),
    (4, 4,  '40 bags PPC cement and 200 kg TMT 12mm, delivery to site tomorrow'),
    (5, 10, 'Need 10 LED bulb 9W and 2 MCB 32A'),
    (6, 1,  'Need 20 PVC pipe half inch, 30 elbow half inch and 2 solvent cement. Please send rate.');

-- HSN codes (chapter-level headings) for the GST invoice.
UPDATE products SET hsn = CASE
    WHEN id BETWEEN 1 AND 9 THEN '3917'   -- PVC and CPVC pipes, hoses, conduit, fittings
    WHEN id = 10 THEN '8481'              -- valves
    WHEN id = 11 THEN '3506'              -- solvent cement (adhesive)
    WHEN id BETWEEN 12 AND 14 THEN '8544' -- insulated wire
    WHEN id BETWEEN 15 AND 17 THEN '8536' -- switches, sockets, MCBs
    WHEN id IN (18, 19) THEN '8539'       -- LED lamps
    WHEN id = 20 THEN '3214'              -- wall putty
    WHEN id IN (21, 22) THEN '3209'       -- water-based paints
    WHEN id = 23 THEN '3208'              -- enamel paint
    WHEN id IN (24, 25) THEN '2523'       -- cement
    WHEN id = 26 THEN '7214'              -- TMT bars
    WHEN id = 27 THEN '7217'              -- binding wire
    WHEN id = 28 THEN '9017'              -- measuring tape
    WHEN id = 29 THEN '8202'              -- hacksaw
    WHEN id = 30 THEN '3919'              -- PTFE tape
END
WHERE id BETWEEN 1 AND 30;
