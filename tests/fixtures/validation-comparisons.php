<?php

// Numeric field comparisons, with the numeric measurement made explicit in Classic.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php');
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));
$fixtures = [];
$values = [null, '', " \t\n", false, true, [], ['x'], ['a' => 'x'], 'text', 'NaN', 'inf',
    -10, -0.5, 0, 0.5, 10, '-0', '0001', '+1', '.5', '5.', ' 5 ', '1e3', '1e-3',
    '9007199254740992', '9007199254740993', '9007199254740994', '9007199254740993.0',
    '9.007199254740993e15', '9007199254740993.000000000000000001',
    '18446744073709551615', '-170141183460469231731687303715884105728',
    '340282366920938463463374607431768211455'];
$references = [null, -10, -0.5, 0, 0.0, 0.5, 10, 10.0, ' 5 ', '1e3', '1e-3',
    '9007199254740993', '9007199254740993.000000000000000001', '18446744073709551615',
    '-170141183460469231731687303715884105728', '340282366920938463463374607431768211455'];
foreach (['gt', 'gte', 'lt', 'lte'] as $rule) {
    foreach ([false, true] as $nullable) {
        foreach ([[], ...array_map(fn ($value) => ['maximum' => $value], $values)] as $left) {
            foreach ([[], ...array_map(fn ($value) => ['minimum' => $value], $references)] as $right) {
                $input = $left + $right;
                $rules = ['bail', 'numeric', $rule.':minimum'];
                if ($nullable) { $rules[] = 'nullable'; }
                $validator = $factory->make($input, ['maximum' => $rules], [],
                    ['maximum' => 'Maximum price', 'minimum' => 'Minimum price']);
                $fixtures[] = ['rule' => $rule, 'nullable' => $nullable,
                    'input' => (object) $input, 'errors' => (object) $validator->errors()->messages()];
            }
        }
    }
}
file_put_contents(__DIR__.'/validation-comparisons.json', "[\n".implode(",\n", array_map(fn ($fixture) => json_encode($fixture, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES | JSON_PRESERVE_ZERO_FRACTION), $fixtures))."\n]\n");
