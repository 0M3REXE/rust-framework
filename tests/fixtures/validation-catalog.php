<?php

// Built-in rule behavior and English messages from Laravel Classic's validator.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php');
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));
$fixtures = [];
$record = function ($rule, $args, $input, $nullable = false, $labels = []) use (&$fixtures, $factory) {
    $classic = match ($rule) {
        'min_length' => 'min',
        'max_length' => 'max',
        'one_of' => 'in',
        'not_one_of' => 'not_in',
        default => $rule,
    };
    $parameters = array_map(fn ($v) => is_null($v) ? 'null' : (is_bool($v) ? ($v ? 'true' : 'false') : (string) $v), $args);
    $rules = [$classic.(count($args) ? ':'.implode(',', $parameters) : '')];
    if ($nullable) { $rules[] = 'nullable'; }
    if (in_array($rule, ['min_length', 'max_length'])) {
        array_unshift($rules, 'string');
    }
    $validator = $factory->make($input, ['test_value' => $rules], [], $labels);
    $fixtures[] = ['name' => $rule.' '.json_encode($input).' nullable='.($nullable ? 'yes' : 'no'),
        'rule' => $rule, 'args' => $args, 'nullable' => $nullable, 'labels' => (object) $labels,
        'input' => (object) $input, 'errors' => (object) $validator->errors()->messages()];
};
$rules = [
    'accepted' => [], 'declined' => [], 'filled' => [], 'present' => [], 'missing' => [], 'prohibited' => [],
    'ascii' => [], 'alpha' => [], 'alpha_dash' => [], 'alpha_num' => [], 'lowercase' => [], 'uppercase' => [],
    'hex_color' => [], 'ip' => [], 'ipv4' => [], 'ipv6' => [], 'mac_address' => [], 'json' => [], 'uuid' => [], 'ulid' => [], 'base64' => [],
    'digits' => [3], 'digits_between' => [2, 4], 'min_digits' => [3], 'max_digits' => [3],
    'starts_with' => ['pre', 'yes', ''], 'ends_with' => ['end', 'yes', ''],
    'doesnt_start_with' => ['pre', 'yes', ''], 'doesnt_end_with' => ['end', 'yes', ''],
    'one_of' => ['yes', '1', ''], 'not_one_of' => ['yes', '1', ''],
];
$values = [null, '', " \t\n", false, true, 0, 1, 1.0, 1.0000000000000002, 1e14, 1e13, 1e-4, 1e-5, -0.0, 123456789012345.0, 99999999999999.9, 12, 123, -123, 123.5, '0', '1', '001', 'yes', 'on', 'true', 'no', 'off', 'false', 'YES', 'lower', 'UPPER', 'pre-end', 'under_score', 'é', "e\u{0301}", '漢字', '²', '😀', [], ['x'], ['a' => 'x']];
foreach ($rules as $rule => $args) {
    foreach ([false, true] as $nullable) {
        $record($rule, $args, [], $nullable);
        foreach ($values as $value) {
            $record($rule, $args, ['test_value' => $value], $nullable);
        }
    }
}
foreach ([
    'hex_color' => ['#abc', '#AbCd', '#abcdef', '#ABCDEF01', '#abcd\n', "#abc\n", '#abcde', '#ggg', '#123456789', 'abc'],
    'ip' => ['127.0.0.1', '::1', '2001:db8::1', '01.2.3.4', '1.2.3', '256.0.0.1', 'fe80::1%en0'],
    'ipv4' => ['127.0.0.1', '::1'], 'ipv6' => ['127.0.0.1', '::ffff:192.0.2.1'],
    'mac_address' => ['00:1A:2b:3C:4d:5E', '00-1A-2b-3C-4d-5E', '00:1A-2b:3C:4d:5E', '0:1:2:3:4:5', '001A.2b3C.4d5E', '00.1A.2b.3C.4d.5E', '001A:2b3C:4d5E', '001A-2b3C-4d5E'],
    'json' => ['{}', '[]', 'null', 'false', '12', '"hello"', '[1,]', '{"x":1,"x":2}', '1e400', 'NaN', '"\\uD800"', '"\\uDC00"', '"\\uD83D\\uDE00"', str_repeat('[', 129).'0'.str_repeat(']', 129), str_repeat('[', 511).'0'.str_repeat(']', 511), str_repeat('[', 512).'0'.str_repeat(']', 512)],
    'uuid' => ['00000000-0000-0000-0000-000000000000', 'ffffffff-ffff-ffff-ffff-ffffffffffff', '550E8400-E29B-41D4-A716-446655440000', '550e8400e29b41d4a716446655440000', "550e8400-e29b-41d4-a716-446655440000\n"],
    'ulid' => ['01ARZ3NDEKTSV4RRFFQ69G5FAV', '01arz3ndektsv4rrffq69g5fav', '00000000000000000000000000', '7ZZZZZZZZZZZZZZZZZZZZZZZZZ', '8ZZZZZZZZZZZZZZZZZZZZZZZZZ', '01ARZ3NDEKTSV4RRFFQ69G5FAI'],
    'base64' => ['Zg==', 'Zm8=', 'Zm9v', 'Zg', 'Zh==', 'Zg===', "Zg==\n", 'SGVsbG8_', '8J+YgA=='],
    'digits' => ['１２３', '+123', '123 ', '1e2', '12.3'],
    'lowercase' => ['ΟΣ', 'ος', 'İ', 'i'], 'uppercase' => ['STRASSE', 'Straße', 'ẞ'],
] as $rule => $extras) {
    foreach ($extras as $value) {
        $record($rule, $rules[$rule], ['test_value' => $value]);
    }
}
$conditions = ['required_if', 'required_unless', 'accepted_if', 'declined_if', 'present_if', 'present_unless', 'missing_if', 'missing_unless', 'prohibited_if', 'prohibited_unless'];
foreach ($conditions as $rule) {
    foreach (['ship', null] as $expected) {
        foreach ([[], ['delivery' => null], ['delivery' => 'ship'], ['delivery' => 'pickup']] as $other) {
            foreach ([[], ['test_value' => null], ['test_value' => ''], ['test_value' => false], ['test_value' => 0], ['test_value' => 'yes'], ['test_value' => 'no'], ['test_value' => 'value'], ['test_value' => []]] as $input) {
                $record($rule, ['delivery', $expected], $input + $other, true, ['test_value' => 'Shipping address', 'delivery' => 'Delivery method']);
            }
        }
    }
}
foreach (['required_if_accepted', 'required_if_declined', 'prohibited_if_accepted', 'prohibited_if_declined'] as $rule) {
    foreach ([[], ['delivery' => true], ['delivery' => false], ['delivery' => 'yes'], ['delivery' => 'no'], ['delivery' => 1], ['delivery' => 0], ['delivery' => 1.0], ['delivery' => 'YES']] as $other) {
        foreach ([[], ['test_value' => null], ['test_value' => ''], ['test_value' => 0], ['test_value' => 'value']] as $input) {
            $record($rule, ['delivery'], $input + $other, true);
        }
    }
}
foreach (['required_with', 'required_with_all', 'required_without', 'required_without_all', 'present_with', 'present_with_all', 'missing_with', 'missing_with_all', 'prohibits'] as $rule) {
    foreach ([[], ['first' => null], ['first' => ''], ['first' => 0], ['first' => false], ['first' => 'x'], ['first' => 'x', 'second' => null], ['first' => 'x', 'second' => 'y']] as $other) {
        foreach ([[], ['test_value' => null], ['test_value' => ''], ['test_value' => 'x']] as $input) {
            $record($rule, ['first', 'second'], $input + $other, true, ['first' => 'First choice', 'second' => 'Second choice']);
        }
    }
}
foreach (['same', 'different'] as $rule) {
    foreach ([null, false, true, 1, 1.0, '1', 'x', ['a','b'], ['a' => 1, 'b' => 2], ['b' => 2, 'a' => 1]] as $left) {
        foreach ([[], ['other' => $left], ['other' => 'x'], ['other' => ['a' => 1, 'b' => 2]]] as $other) {
            $record($rule, ['other'], ['test_value' => $left] + $other);
        }
    }
}
foreach (['max_length', 'min_length'] as $rule) {
    foreach (['é', "e\u{0301}", 'abc', 'abcd', '😀😀😀'] as $value) {
        $record($rule, [3], ['test_value' => $value]);
    }
}
foreach (['required', 'string', 'confirmed', 'max_length', 'min_length'] as $rule) {
    $record($rule, in_array($rule, ['max_length', 'min_length']) ? [3] : [], ['test_value' => $rule === 'min_length' ? 'x' : ($rule === 'string' ? false : ($rule === 'required' ? null : 'long'))]);
}
file_put_contents(__DIR__.'/validation-catalog.json', "[\n".implode(",\n", array_map(fn ($fixture) => json_encode($fixture, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES | JSON_PRESERVE_ZERO_FRACTION), $fixtures))."\n]\n");

$translations = require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php';
$defaults = [];
foreach (array_unique(array_merge(array_column($fixtures, 'rule'), ['min_items', 'max_items', 'distinct', 'array', 'integer', 'between', 'numeric', 'boolean', 'selected', 'email', 'url', 'min_value', 'max_value', 'decimal', 'multiple_of', 'gt', 'gte', 'lt', 'lte', 'date', 'datetime', 'after', 'after_or_equal', 'before', 'before_or_equal', 'regex', 'not_regex'])) as $rule) {
    $defaults[$rule] = match ($rule) {
        'min_length' => $translations['min']['string'],
        'max_length' => $translations['max']['string'],
        'min_items' => $translations['min']['array'],
        'max_items' => $translations['max']['array'],
        'between' => $translations['between']['numeric'],
        'selected' => $translations['enum'],
        'min_value' => $translations['min']['numeric'],
        'max_value' => $translations['max']['numeric'],
        'gt', 'gte', 'lt', 'lte' => $translations[$rule]['numeric'],
        'datetime' => $translations['date'],
        'one_of' => $translations['in'],
        'not_one_of' => $translations['not_in'],
        default => $translations[$rule],
    };
}
ksort($defaults);
file_put_contents(__DIR__.'/validation-default-messages.json', json_encode($defaults, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES)."\n");
