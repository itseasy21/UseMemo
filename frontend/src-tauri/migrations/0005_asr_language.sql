ALTER TABLE meetings ADD COLUMN asr_language TEXT NOT NULL DEFAULT 'auto';
UPDATE meetings SET asr_language = 'en' WHERE asr_model_id LIKE 'parakeet%';
