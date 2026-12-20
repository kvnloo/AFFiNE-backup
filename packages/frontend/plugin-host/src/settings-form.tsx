import { useI18n } from '@affine/i18n';
import { useState } from 'react';

import type { Host } from './host';
import type { Json } from './json';
import { notify } from './ui';

type Field = {
  type?: string | string[];
  title?: string;
  description?: string;
  enum?: Json[];
};

function SettingField({
  field,
  required,
  value,
  onChange,
}: {
  field: Field;
  required: boolean;
  value: Json | undefined;
  onChange: (value: Json | undefined) => void;
}) {
  const t = useI18n();
  if (field.enum) {
    return (
      <select
        value={JSON.stringify(value) ?? ''}
        onChange={event => onChange(JSON.parse(event.target.value))}
      >
        <option value="" disabled>
          {t['com.affine.plugins.choose-value']()}
        </option>
        {field.enum.map(v => (
          <option key={JSON.stringify(v)} value={JSON.stringify(v)}>
            {String(v)}
          </option>
        ))}
      </select>
    );
  }
  switch (field.type) {
    case 'boolean':
      return (
        <input
          type="checkbox"
          checked={!!value}
          onChange={event => onChange(event.target.checked)}
        />
      );
    case 'number':
    case 'integer':
      return (
        <input
          type="number"
          required={required}
          step={field.type === 'integer' ? 1 : 'any'}
          value={String(value ?? '')}
          onChange={({ currentTarget }) =>
            onChange(
              currentTarget.value === ''
                ? undefined
                : currentTarget.valueAsNumber
            )
          }
        />
      );
    case 'string':
      return (
        <textarea
          value={String(value ?? '')}
          onChange={event => onChange(event.target.value)}
        />
      );
    default:
      // Use JSON for unions so null stays distinct from an empty string or false.
      return (
        <textarea
          defaultValue={JSON.stringify(value, null, 2)}
          onChange={event => {
            try {
              onChange(JSON.parse(event.target.value));
              event.target.setCustomValidity('');
            } catch {
              event.target.setCustomValidity(
                t['com.affine.plugins.invalid-json']()
              );
            }
          }}
        />
      );
  }
}

export function SettingsForm({
  runtime,
  id,
  schema,
}: {
  runtime: Host;
  id: string;
  schema: Record<string, unknown>;
}) {
  const t = useI18n();
  const [workspace, setWorkspace] = useState(false);
  const fields = (schema.properties ?? {}) as Record<string, Field>;
  const required = Array.isArray(schema.required) ? schema.required : [];
  function initialValues(workspace: boolean) {
    const values = runtime.settings(id, workspace);
    for (const key of required) {
      const field = fields[key];
      if (!field || field.enum || values[key] !== undefined) {
        continue;
      }
      if (field.type === 'boolean') {
        values[key] = false;
      } else if (field.type === 'string') {
        values[key] = '';
      }
    }
    return values;
  }
  const [values, setValues] = useState(() => initialValues(false));
  function updateField(key: string, value: Json | undefined) {
    setValues(previous => {
      if (value !== undefined) {
        return { ...previous, [key]: value };
      }
      const next = { ...previous };
      delete next[key];
      return next;
    });
  }
  return (
    <form
      className="ext-settings-form"
      onSubmit={event => {
        event.preventDefault();
        try {
          runtime.save(id, values, workspace);
          notify(t['com.affine.plugins.settings-saved']());
        } catch (err) {
          notify(String(err));
        }
      }}
    >
      {runtime.binding.current &&
        runtime.entries
          .get(id)
          ?.manifest.capabilities.includes('workspace.write') && (
          <label>
            <input
              type="checkbox"
              checked={workspace}
              onChange={() => {
                setWorkspace(!workspace);
                setValues(initialValues(!workspace));
              }}
            />
            {t['com.affine.plugins.workspace-settings']()}
          </label>
        )}

      {Object.entries(fields).map(([key, field]) => (
        <label key={key} style={{ display: 'grid', gap: 4, margin: '12px 0' }}>
          {field.title ?? key}
          <SettingField
            key={String(workspace)}
            field={field}
            required={required.includes(key)}
            value={values[key]}
            onChange={value => updateField(key, value)}
          />
          <small>{field.description}</small>
        </label>
      ))}
      <button type="submit">{t['com.affine.plugins.save-settings']()}</button>
    </form>
  );
}
